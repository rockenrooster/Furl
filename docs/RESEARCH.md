# What was tried

Measured while the format was made, so that nobody has to find it out again. Sizes are relative to the version of that
moment; a percent here is a percent of the archive.

Written while Furl was in C++ (up to version 1.1.1). The Rust version works the same way, and functions kept their names: `direct_encoder.cpp` is
`archive/direct.rs` now, `optimal.cpp` and `far.cpp` are in `codec/lz`. `tools/same.py` compared what two compilers made; now there is only one.

## Text

- The run coder behind the block sort is close to what can be had: a much stronger model (more contexts, two passes) gained
  0.7 %. What PPMd is ahead by on markup and tables with a structure (up to 15 % on XML) comes from contexts that a block
  sort does not have.
- Sorting or LZ is decided for every piece on a sample, with what both really make of it, and a price for changing the way
  (`choose_ways()`). What a sample of 128 KB says is not what comes out in the end, though. By how many percent LZ needs more (+) or
  less (-) than sorting, for samples of 32, 128 and 1,024 KB, and in the end:

  | | 32 KB | 128 KB | 1 MB | true |
  |---|---:|---:|---:|---:|
  | nci (chemical structures) | -3.7 | +6.4 | +27.5 | +33.9 |
  | dickens (prose) | -2.6 | -0.1 | +1.2 | +14.4 |
  | webster (dictionary) | +0.4 | +5.4 | +10.9 | +16.7 |
  | C sources and headers | -4.2 | -1.7 | -1.9 | -6.8 |
  | C headers | +0.1 | +3.1 | +4.8 | -2.2 |
  | JSON | +1.0 | +3.8 | +5.9 | -0.7 |

  No limit on the value for 128 KB is right for all of them. The trend is: twice the value for 128 KB less that for 32 KB separates them
  with room to spare, and the second trial costs 2 % of the time (`Coder::guess()`).
- Only repeats of 192 bytes and more are taken out before the sort. From shorter ones on the sort would be quicker (up to
  13 % of the time of `-2`), but the result larger.

- **How much a trial needs to see.** A trial of the whole piece (2 MB at `-3`) chooses best, but a sixth of the time went there. 512 KB from the middle, and 128 KB for the
  trend, choose another way for 111 of 397 pieces of the packages and 2 of 32 of the C headers, which made both 0.4 % larger: such a piece holds files that have little
  in common, and the trend was carried on to four times the sample, however large the piece was. The same 512 and 128 KB in 16 parts from all over the piece, with
  the trend carried on to its real size, choose like the whole piece in all 16 sets. By how many percent the ratio of both ways is off, for pieces of more than 700 KB,
  in the middle and for the worst tenth: 2.5 and 11 from the middle of the piece, 1.0 and 3.7 from all over it. With 384 KB some choices change (0.05 to 0.3 %), with 256 it
  depends on luck. Archives keep their size, also of five more sets that had no part in this (sources of Go and Rust, documents), and packing takes less time: 11 to 16 % for
  Python's source code as folder and tar file, for headers and Go, 10 to 14 % of the processor time for Silesia.
- The same for the small trial of `-2` (128 KB) changes nothing for most sets, makes JSON 0.55 % smaller, JavaScript 0.5 % and the documents of Rust packages 0.3 % larger. These
  are near ties. So that level keeps its sample from the middle.
- What single pieces really cost when they go the other way shows that LZ is better for headers than even the trial of the whole piece says, by 10 to 20 KB per megabyte: they repeat
  each other over many megabytes. Still, the choices were wrong for only 7 of 311 pieces in twelve sets, and only three of these cost more than 3 KB (3, 9 and 23), so that is not worth more effort.

## Values that come again far away

A table of 65,536 random values of 16 bytes, a million times one of them: `-3` left that at 100 % and `-2` at 93 (7-Zip 19.4 %), because nothing in 128 KB comes twice.

- **To notice it.** While the first look at a group is taken, eight bytes are remembered at some places that are chosen by what stands there (an eighth of all that is not text, one place in 256), and
  how many of them stand somewhere else in the group, more than 64 KB away. Lists of 12 to 64 bytes, with 1,000 to 400,000 values: 34 to 81 %. Random data 0, photographs up to 2.1 %, parts
  of Silesia that hardly shrink 4.1. Binary data in general has much that comes again as well (Silesia up to 49 %, packages 45), but shrinks to less than half in the trial. So the limit is 5 % for what is hopeless in the trial, and
  25 % if half or more is left there: that is how lists look that have a number beside each value.
- **What it costs.** One place in 64 took 4 to 7 % of the processor time for random data. With one in 256 the difference is lost in the noise: -0.2 and -0.8 % for random data, +1.5 and -0.5 % for photographs (41 runs in turns).
- **At `-2`** such pieces leave the usual blocks, which know nothing of each other, and go through LZ as one stream. The normal search took 0.15 s for 16 MB. As there is nothing else to be found, one look for
  eight bytes in every fourth place and the fast parser do as well: 0.07 s and 1 % more. If there are numbers beside the values that makes it 49 % larger, so then the normal search stays.

| 16.8 MB each | before `-2` / `-3` | now `-2` / `-3` | 7-Zip -mx5 | zstd |
|---|---|---|---:|---:|
| values of 16 bytes | 92.9 / 100 % | 19.7 / 19.5 % | 19.4 % | 70.2 % |
| values of 32 bytes | 95.5 / 100 % | 20.8 / 20.5 % | 19.2 % | 78.4 % |

## LZ

- The coder spends as many bits as LZMA's for the same choice of matches. What counts is the choice.
- A long match is best followed back to where it begins, and one of 17 to 63 bytes also offered to the position where it
  ends (`Finder`, `optimal.cpp`): together 2.3 % at `-2` and 1.6 % at `-3`.
- Several ways per position in the search: 0.26 % at most.
- Not worth it: a second pass (0.07 %, and almost half of the encoder's time, so since 1.1.0 there is only one at `-3`, too), a
  fourth candidate (0.07 % for 6 % of the time), a table for 16 bytes (0.07 %), prices for the low bits of distances (0.25 % for a
  single kind of file).
- How many tables the search has, on 62 MB of source code with its words replaced, with 16 threads: two (3 and 5 bytes) 14.17 MB in
  187 ms, three (3, 4, 6) 13.97 in 229, four (2, 3, 4, 6) 13.95 in 259, eight 13.87 in 397. Four are the normal search now.
- What the search over the whole stream (`far.cpp`) looks for, on the same: repeats of 8 bytes 14.17 MB, of 6 bytes 14.10, of 6 and 12
  14.02, of 6 and 16 14.01, all in every second position. The six bytes in every position save another 0.4 %, a third length 0.1 %.
- Half of what it finds says the same as the match one position before, and what is closer than 16 KB the block's own tables find
  as well. Without both, coding takes 7 to 13 % less time for the same size.
- Nothing but a comparison of what both compilers make finds decisions that depend on the compiler (`tools/same.py`).

## One level that is ahead of 7-Zip in size and of zstd in speed

Since 1.1.0 that is `-2`: for folders, and with 16 cores for large mixed files as well. On Silesia it needs 2.7 seconds of processor time to
pack and 2.0 to unpack where 1.0.0 needed 8 to 9 and 2.4, for archives that are 8.6 % larger. zstd's default needs a good second, so with
eight cores it is quicker to pack such a file. What it took:

- One task per block from reading to payload (`direct_encoder.cpp`) instead of a chain of steps over all data. Every step finds
  its input in the cache, and there is no waiting between steps.
- Looking at an eighth of the data. All decisions come from samples of 8 KB. For 200 MB that takes 4 ms through a mapping, and 15 to
  20 with a call for each.
- The vectorised search of the quick codec in front of the adaptive LZ coder: 4 to 6 % larger than with the normal search, in a
  third of the time.
- Text in blocks of 2 MB. All of Silesia with blocks of 1.5, 2, 3 and 4 MB: 48.56, 48.29, 48.02 and 47.80 MB.

Tried and left out:

- Coding runs by the rank of their byte (how many others came since) with short lengths in the same symbol: 3 and 6 % larger on
  two texts.
- rANS encoding with reciprocals instead of a division: slower on Zen 3.
- Sorting and coding side by side on purpose, because one waits for the memory and the other for the processor. Alone in a loop
  that brings 15 %, in the program nothing that can be measured.
- Trials on less than 128 KB: with 96 the wrong way is chosen for one of the twelve files of Silesia, which costs 0.5 %.

- What waits for whom: with 31 threads and blocks of 1 MB, a file of 70 MB is little more than two rounds of work. The longest blocks
  have to come first, and the filter for machine code takes longer than all else that is done to a block (`Task::cost()`: 2.5 %).
  Programs need no trial, so without text they begin while samples of the rest are tried (2.3 %; with text it was 3 % slower, because
  then the text should begin). A single LZ block of text that came last made all threads wait for 26 ms.
- Not to give photographs to the strong coder: it makes a literal of nearly every byte, takes four times as long as the quick codec
  and gains 0.3 to 1.5 %. In a tar file they come in small stretches, for which that was not asked before (7 % of the time for such a file).

Text is where this has its price. In source code, style sheets and the like, files repeat each other at a distance, and blocks of 2 MB
that know nothing of each other do not see that. Up to 32 % more than with 7-Zip was the result for folders of a few megabytes. LZ with a
full search and distant matches, or blocks of 8 MB, bring it back, but need two to three times the processor time. In two cases that
hardly shows:
- For up to 64 MB of text: there are not enough blocks for all threads anyway.
- For small files, 48 KB on average or less, however many there are. A virus scanner looks at each one when it is opened, which takes
  0.2 ms and more. `tar | zstd` opens one after the other and needs a second for 100 MB of source code in 4,500 files; Furl reads them
  side by side and has most of that second left. This made the archive 7 % smaller, and smaller than that of 7-Zip. What counts is the
  average of all files: the libraries in a folder of Python packages (835 MB in 21,739 files, half of them programs) are large files, and
  packed the direct way they made the archive 9 % larger than that of 7-Zip instead of 5 % smaller.

What is left is a single large file full of source code, such as a tar file: there 7-Zip stays ahead by 10 %. By kind of file, in KB, text
sorted in blocks of 2 MB / 16 MB / LZ with a full search / 7-Zip -mx9: Python 5,228 / 5,013 / 5,002 / 5,014, C 2,119 / 1,981 / 2,127 /
2,141, headers 1,423 / 1,442 / 1,231 / 1,242, reStructuredText 2,198 / 2,027 / 2,241 / 2,310.

Tried for source code and left out:

- More words in the dictionary: 0.02 %. A dictionary of its own for every kind of file is worth as much as it takes.
- To take repeats from 64 bytes on out of the group, so that blocks do not have to see each other: 0.3 %. Each one takes about five
  bytes in the index and tears apart what surrounds it. Where LZ sees all the text, even those from 512 bytes on are better left to it:
  in a folder of style sheets the list of them took 2.4 % of the archive. There it is 2 KB now.

### What was still missing with 1.4

With 1.4 three of nine sets were behind zstd in time, two behind 7-Zip in size, and packages took six times as long as zstd. Where `-2` was far ahead on one side, that lead was
spent on the other. All times of this part were taken in turns with zstd on a busy PC, best / middle of several runs.

**What is packed in files** was what cost packages and py their time. The packages have 55,892 units of DEFLATE, 244 MB packed and 873 MB of content. To take notes needs 45 s of processor time
and to make them again 34 s (13 to 33 and 19 to 42 MB of content per second and thread, which depends on the packer). So the price goes by the content, and what is saved by the packed bytes: `-2`
takes the streams with the least content for a packed byte first and stops when a budget is used up. By how much content that is, in proportion to the size of the files:

| packages, content opened | none | 1/10 | 1/4 | 2/5 | 3/5 | as much | all |
|---|---:|---:|---:|---:|---:|---:|---:|
| archive in MB (7-Zip 228.3) | 232.2 | 225.2 | 216.9 | 209.7 | 202.0 | 183.5 | 136.5 |
| packing in s (zstd 0.5 to 0.65) | 0.41 | 0.62 | 0.74 | 0.90 | 1.05 | 1.73 | 3.52 |

An eighth and 16 MB on top it is now. (Streams are handed out one by one to be cut into units: in handfuls of eight a thread could get five long ones in a row, and all others waited for 40 ms.) Measured once more with the scanner off: MB that are free, share of the rest, size of `packages` in MB, seconds to pack (best / middle; zstd 0.498 / 0.589): 16 and 1/8, as it is, 219.81, 0.516 / 0.567; 8 and 1/8 221.44, 0.488 / 0.511; 8 and 1/12 223.61, 0.429 / 0.464; 0 and 1/8 223.36, 0.442 / 0.484; 0 and 1/12 225.87, 0.392 / 0.428; 0 and 1/16 227.18, 0.385 / 0.423. `packages2` needs all of it: with 12 MB it is larger than with 7-Zip (104.48 against 104.33 MB). In `py` it is pictures with 65 MB of content in 2.1 MB that nobody wants to open: they save 0.28 MB. With no more than 0, 6, 12, 20, 40 times the content, and all: 19.79, 18.34, 18.28,
18.18, 18.12 and 17.67 MB. The limit is 64. The sizes come from headers and directories; only streams without any are looked at.

**Around the work** there was more to be gained than in it, as such a job is over after 80 to 600 ms: to map a file once instead of twice, not to search a TAR file whose members do not say that they are packed,
to unpack contents where they stay instead of copying them there, to look at everything once and not again after opening, and to let the blocks in front of the last text be written while it is still being packed.

**Large folders.** Tar reads one file after the other, 210 to 540 MB/s here, so for a folder of several gigabytes there is much more time than for a file of that size. The direct way needed half of it. `bigfolder` (what the compiler
leaves behind for a Rust project, 5.9 GB in 10,061 files) and, to check it, the same of another project (3.7 GB in 6,027):

| | bigfolder | | bigfolder2 | |
|---|---:|---:|---:|---:|
| 7-Zip -mx9 | 947.5 MB | | 538.6 MB | |
| tar and zstd | 1,569.7 | 15.2 / 16.0 s | 985.3 | 9.6 / 10.6 s |
| the direct way | 1,066.4 | 7.5 / 8.1 | 739.1 | 5.3 |
| the thorough way as for small files | 766.4 | 19.5 | 539.1 | 14.3 / 17 |
| the same in haste: `MUCH` in `thorough.rs` | 784.7 | 11.2 / 12.2 | 549.5 | 9.1 / 9.2 |
| `-3` | 763.8 | 25.8 | 537.1 | 20.8 |

- What `MUCH` leaves out, on bigfolder2: one look for eight bytes in every eighth place of the stream instead of two for six and sixteen in every second one, and blocks of 1 MB instead of 2 (550.3 MB in 9.1 s; every fourth place 545.9 in 10.9 s,
  blocks of 2 MB 549.0 in 9.4 s). Samples for the first look and one answer for up to 16 MB of a kind instead of 4 save 1.5 s of 280 s of processor time each and change nothing.
- **Who reads.** Groups after the first one were read when nothing else was left to do. Then the processor waited for the disk and after that the disk for the processor: five of 32 threads on average. With eight
  threads that do nothing else 9.8 became 8.7 s. Four or sixteen of them make no difference.
- **A lighter search**, over 430 MB of such files. Tables for 2, 3, 4 and 6 bytes take 52 ns for a byte. Without the one for 2 bytes +0.45 % and 50.6 ns, only 3 and 6 bytes +0.68 % and 44.7, only 4 bytes +1.27 % and 41.5; to pass over more
  positions (`PER_BYTE` 6 or 10 instead of 3) +0.1 % and nothing gained. All of bigfolder2 with 3 and 6: 554.8 instead of 550.3 MB, 8.5 instead of 9.1 s. Not needed.
- **The quick search with matches from far away.** The search of the quick codec knows nothing outside of its block. Matches from the index of the whole stream, put between its own wherever that saves something, make text 5 to 8 % smaller
  (py.tar 15.90 to 15.09, go.tar 15.93 to 14.67 MB, only the symbols) for 24 to 25 ns a byte instead of 18 to 21, which beats sorting in blocks of 2 MB for Go (15.06) but not for Python (14.86). bigfolder2 came to 622 MB in 6.3 s with it, bigfolder to
  882 MB in 11.5. As the full search was quick enough in the end, that was left out again. It is in commit d7d4a4e (`Weaver` in `codec/lz/parse.rs`). A full search only for blocks that keep more than 15 % of their size: 564 MB, no time saved.

- **Folders full of packed files** lose by it: both sets of packages as one folder of 400 MB took 1.55 instead of 0.60 s for 321.0 instead of 325.7 MB, and tar with zstd needs 0.87. What hardly shrinks takes the full search three times as
  long. So a group of which 15 % or more look random goes the direct way in such a folder, too: 325.3 MB in 0.78 s. In both build folders it is 4 % at most, in the packages 31 % at least.
- **Folders of a single group** lose as well, because there no group overlaps with another one: packages 0.77 instead of 0.50 s and no smaller, packages2 twice the time for 1.6 % less.

**What is still open is `py.tar`**, a single file of 80 MB full of source code: 22.1 MB, 7-Zip 20.1, and there zstd needs only 0.14 to 0.19 s. Furl takes 0.16 to 0.18 s with 32 threads, 5 s of processor time or 60 ns a byte, and to sort and code a byte of
text takes 33 to 58 of them. What makes it smaller costs more: what is packed in it opened 20.3 MB in 0.40 s, the text the thorough way as well 19.1 MB in 0.57. The normal search with far matches makes 13.57 MB of the text instead of 14.86, for 76 to 89 ns. To reach the
goal there, something has to find what files share over 100 MB and spend less than 40 ns a byte for everything. Tried since:

- *The order of the members.* The folder itself packed the direct way makes 21.34 MB, but not because its files are in order of type: with the pieces of text sorted by the type of the member that they lie in, the TAR file gets 0.2 % larger.
- *Repeats.* What makes the difference is 1 MB (py) and 7 MB (go) of repeats from 1 KB on, which samples do not show. The fingerprints that archives of several groups use find them in a single file as well: py.tar -1.4 %, go.tar -2.7 %,
  silesia.tar -0.3 %, x64.tar -0.05 %, media.tar -0.5 %. But nothing else can begin before they are there, and that takes 15 ms for 100 MB: 9 % of the time for py.tar, 11 % for silesia.tar, 5 % for x64.tar.
- *What is packed in there*, only streams with up to 4 (6) times as much content: 20.56 (20.27) MB. On top of 160 ms come 10 to search the file, 18 to copy it, 50 for the notes and 25 to look at everything once more. The names in the TAR file could spare the
  search, and mapped memory with room behind it the copy. Then 25 to 40 ms would be left. With fingerprints that would be about 20.2 MB in 0.2 s: the size of 7-Zip, but slower than zstd. So one side would be reached and the other one lost.
- *One round of blocks.* 91 MB of text are 51 blocks for 32 threads, and the second round looks half empty. But 32 blocks of 2.8 MB take as long (0.159 instead of 0.153 s), as do 64 smaller ones: with fewer blocks at a time each one is quicker, because
  threads do not share cores and cache any more. 0.1 % smaller, go.tar 0.5 %.

### The quickest level and small files

`-1` was quicker than zstd everywhere, and smaller on 33 of 34 sets. 1,030 small SVG files came out 7 % larger: blocks of a megabyte know nothing of each other, and zstd looks back 2 MB in the TAR file. As it takes longer to open small files than to pack them, there is time for
the coder of `-2` with the same quick search: 5 to 8 % smaller for ten folders of small files, for 10 to 20 % more time. Up to 8 MB of text there are fewer blocks than threads, so blocks of 3 MB cost little and let files see each other: SVG 1.54 MB (zstd 1.61), CSS and scripts another 4 to 7 % less.
Sorted text would be 10 to 20 % smaller than before, but takes twice the time, and SVG gets larger with it.

**Unpacking thousands of small files** takes as long as with tar on Windows, or longer: 11,476 files 9.2 s, tar 4.7. Nothing in Furl is slow there. A program of 60 lines that only writes these files takes 9.0 to 9.8 s, whether with 1, 2, 4 or 32 threads, for reading and writing or only for writing, with or without a date.
Closing is what takes the time, and not evenly: about every hundredth file waits for 40 to 100 ms, these are 1 % of the files and 91 % of the time. So the virus scanner lets a program that it does not know make 1,200 files a second in the long run, and 2,000 to 2,500 for the first thousand. Windows' own `tar.exe` it
lets alone. On Linux the same archive takes 0.7 s. With the scanner switched off the small program takes 2.1 s with four threads or more and 3.3 with one, Furl 2.7, and tar with zstd still 4.8; Python's source code 0.9 and 2.0 to 2.2 s.

## Repeats across groups

Somebody packed the folder of a Rust project with everything the compiler had left there, 7.35 GB in 13,847 files. 7-Zip -mx9 made 897 MB of it,
Furl 1.2 -3 made 1,041 MB. Groups knew nothing of each other, while 7-Zip looks 256 MB back wherever it is. Counted in pieces of 1 KB, 1.23 GB
of the folder repeat something in the same group of 192 MB, 1.69 GB something at most 256 MB back, and 2.89 GB something anywhere before. The first
copy often lies 1 to 2 GB back: `debug` and `release` have the same libraries. Without all of these repeats 7-Zip makes 767 MB, Furl 754 MB. So it
is not the methods that were behind, but how far they saw. All sizes are of this folder.

| | -1 | -2 | -3 |
|---|---:|---:|---:|
| 1.2: every group on its own | 1,846 | 1,596 | 1,041 MB |
| 1.3: copies from earlier groups | 1,386 | 1,224 | 796 MB |

- **The order of files.** By type, then name, then folder instead of by type and path, so that versions of a file lie next to each other: 1,020 instead
  of 1,041 MB, but 0.3 % more for source code. Not worth it.
- **How small the pieces are.** 512 bytes instead of 1 KB: 0.4 % smaller, twice as much memory for fingerprints. Larger ones for archives of more than 8 GB,
  so that their memory stays the same.
- **Where to cut.** One in 64 places is chosen by eight bytes with a few vector instructions, and one in 16 of these by a hash of 48 bytes. To leave the
  hash out and look at sixteen bytes with vectors alone is a third quicker, which hardly shows in the whole, but makes twice as many copies and the
  archive 0.4 % larger: data full of zeros has too few different places.
- **Fuller groups.** What is copied takes no memory for packing. To go on filling a group until 192 MB are left besides the copies: 802 to
  793 MB. Groups of 256 / 384 MB instead: 771 / 752 MB, but already the smaller ones of these take 1.1 GB more memory.
- **Copies in multiples of four bytes.** The coders make use of where in a number of two, four or eight bytes they are. A copy of odd length puts all that
  follows out of step: 22 of them made a folder of programs 0.5 % larger. That goes for the next file as well, since small ones share a block. So a copy
  that ends with a file gives way at its front. Only what goes as a whole file stays as long as it is.
- **Pieces at multiples of sixteen bytes.** Extents were cut into equal parts at any byte. For sounds, which are full of numbers of two bytes, one byte more or
  less decided whether the next megabyte became 136 or 774 KB.
- **Shorter repeats at the quick levels.** Blocks of programs know nothing of each other there, and yet only repeats from 64 KB on were taken out. From 1 KB
  on it is 4 % less, nothing changes for other data. From 512 bytes on another 1 % less here, but 0.3 % more for programs.
- **The list of copies** (250,000 of them) next to each other by kind, distances as differences: a third shorter than one copy after the other.
- **Reading.** Fingerprints take the bytes of a group before anything else can begin. To read all of a big file into fresh memory for that made `-1` 38 %
  slower for 1.1 GB without repeats: 32 threads wait for each other when they all want new pages. In steps of 256 KB, which stay in the cache of a
  core, and once more for packing, it is 24 % at `-1`, 9 % at `-2` and nothing at `-3`. Files with repeats are packed sooner than before.
- **Repeats within a group** come from the same fingerprints. To sample all bytes for them in addition finds a little more (1 % smaller), but takes 10 % longer.
- **Comparing.** Equal fingerprints of 128 bits are equal contents, so only what lies around a repeat has to be compared. In a mapped file, where every
  page that is looked at has a price, this and the small steps save a fifth of the time in the system.

## Files that are packed already

It began with the folder of a released program: 96.2 MB with Furl 1.3, 92.7 with 7-Zip at its strongest. It had a ZIP file with 1,118 files that all lay beside it as well, and a
program of 56 MB with the same files in it once more, and another program, packed. Now it is 39.9 MB at `-3` and 45.9 at `-2`.

- **To foretell what the packer did.** That streams of DEFLATE can be made again from their content and a few notes is known from *precomp* and *preflate*. In the ZIP file from above
  zlib's level 6 explains all but 215 of 13.3 million decisions, in the program all but 1,405 of 42.5 million. The notes for 55 MB of packed bytes take 19 KB.
- **Which packers there are.** Of 200 files of each kind, or as many as were there, the notes took this much of what was packed: JAR 0.2 %, wheels, ZIP, PDF and GZIP less, pictures 7.6. With zlib alone
  it would be 3.7 % for NuGet packages and 8.7 for Rust crates. The first ones come from Intel's version of zlib, which .NET had up to version 8: it looks at the next match before it settles for one,
  hashes with the CRC instruction, and drops matches of three bytes that are more than 12,000 away. The others come from zlib-ng and zlib-rs, whose highest level changes over to the hash chain of a later byte if that goes
  back farther. With both it is 0.1 and 0.02 %. Packages of Windows are packed in parts of 64 KB that do not know each other: 11.5 to 0.7 %. Checked with streams made by zlib 1.3, zlib-ng (Python 3.14)
  and .NET 8 at every level.
- **Which ones stay closed.** Those that try many ways and take the best (Zopfli, 7-Zip, most programs that make pictures smaller) decide by the price in bits. Notes for them would be as large as what they save. A
  fifth of what is packed in the templates of Office is of that kind, and an eleventh of 258 pictures.
- **How large notes may be.** Pictures of 10.7 MB, notes of an eighth of the packed bytes at most: 8.36 MB. A quarter: 8.07, a third: 8.07, all: 8.18.
- **To find the packer.** All 69 manners try the first 1,500 decisions, and one after the other of the best goes on to 24,000 until one is good enough. Most of a file's streams, and most files that follow each other, come
  from the same packer, so its manner is tried first. That made pictures four times as quick to pack.
- **To check the notes** by making the stream again took as long as to take them. What was foretold is remembered instead, and everything else is done as by a reader.
- **Units of a megabyte** can be made again side by side. At the border of two groups, on average half a unit on each side stays closed: half a percent.
- **Speed.** A thread makes 40 to 100 MB of content into packed bytes in a second. What comes next depends on all matches before, so there is no way around zlib's search, but around most of its steps: it looks at up to
  4,096 places with the same three bytes, one after the other. A longer match also has the same four or six bytes, so it is enough to look at places with those, and the numbers that all places have in zlib's chain tell whether
  it would have come so far. The chains for all of that are made in advance, 4 KB at a time in one tight loop; done byte by byte in between, they cost more than they save. 1.3 to 4 times as fast as zlib's way, with the same result.
- **How long to search.** Most streams take less than five places for every byte of content then, some pictures and packages 30. More than 48 is refused, or a small archive could keep a reader busy for minutes.
- **Lines of pictures.** PNG subtracts neighbours from each other before it packs. To undo that as well would save another 9 % of pictures (7.50 to 6.83 MB in a trial with 10.7 MB). Not done yet: it takes another field in the format.

### Line filters of PNG pictures

Not in yet, but on the branch `png-lines`. PNG takes from every byte what its neighbours suggest, with one of five filters for each line. That helps DEFLATE and hides from
Furl's models what the picture looks like. There the filters are undone when a stream has been opened (all filters first, then the dots), and applied again before it is packed. Two halves of the pictures that programs
bring along, 840 to try things out and 1,413 to check them, and sets that have pictures in them, all in MB at `-3`:

| | to try | to check | `go` | `py` |
|---|---:|---:|---:|---:|
| as now | 30.75 | 33.72 | 19.864 | 17.544 |
| undone | 28.61 | 32.46 | | |
| and pictures from 64 KB on are samples of a known shape, without a guess | 28.15 | 31.74 | | |
| and lines that all have the filter "sub" stay as they are | 28.11 | 31.73 | | |
| and known from 8 KB on | 28.09 | 31.66 | 19.919 | 17.390 |
| and LZ blocks of their own from 128 KB on | 28.08 | 31.65 | 19.902 | 17.390 |
| the same, only pictures with 64 KB and more | 28.12 | 31.71 | 19.901 | 17.396 |
| ... with 200 KB and more | 28.22 | 31.98 | 19.873 | 17.400 |
| ... with 300 KB and more | 28.48 | 32.53 | 19.864 | 17.484 |

- **What is in the way** is `go`: its test pictures are the same few again and again, saved in different ways, and LZ finds more in them with their filters than without. No limit leaves all of the gain and nothing of the loss. 200 KB is
  the best compromise: 8.2 and 5.2 % less for pictures, 0.8 % for `py`, 0.04 % more for `go`.
- **At `-2`** it gives 0.4 and 0.3 %, for the time that it takes to undo and redo all of it. Not worth it there.
- **Did not pay:** to try each picture both ways with a quick LZ (16 KB to 1 MB of it, with samples and without) chose no better than to undo all of them; a perfect choice would give 0.7 % more. To leave pictures alone that
  come in several variants, told by the words of their contents, lost most of the gain (28.59 and 32.35). Undoing lines that all have "sub" costs 5.2 and 2.0 %.
- **Next:** bring the branch up to date, undo from 200 KB on and only at `-3`, finish the attacks of the fuzzer for the new fields (`a_picture`, 11 of them, not compiled yet), and measure the time in both directions, which nobody has done yet. The test
  `drawings` passes, 40 times out of 40.
## Versions of a folder

The folder of a Python installation, 4,498 files, 101 MB, at `-2`. The first version takes what an ordinary archive takes, 18.1 MB, and 40 KB more: 12 KB for the header and the two pages, the rest mostly for fingerprints.

| | adds | takes |
|---|---:|---:|
| nothing has changed | 4 bytes | 0.05 s |
| 50 files with one line more or less, 1 MB in all | 3.4 KB | 0.76 s |
| all files are read again, none has changed | 3.1 KB | 1.1 s |
| the whole folder has another name | 86 KB | |

Without versions a second archive takes another 18.1 MB, and one that has both folders in it from the start is 341 KB larger than with one of them. The 86 KB are the list of files alone, 19 bytes for each.

- **Changed files.** Large pieces, cut where the content says so and 64 KB on average, are known by their fingerprints. With nothing but these the 50 files took 32 KB, because most files are smaller than a piece. To unpack the older self of a
  file and compare byte by byte: 6 KB. To count words for the dictionary only in what is left then, and to see that a changed file is the same as another old one: 3.2 KB.
- **Parts of an old file in a new one** begin and end in the middle of large pieces. Followed beyond the last piece that is known, up to 1 MB: from 1.26 MB to less than 60 KB for a file put together from parts of an old one.
- **Fingerprints** are the first 24 bytes of SHA-256. Nobody compares the contents behind them, because they would have to be unpacked for that, so two different ones must never look the same, not even if somebody wants them to. Files below 64 KB
  have none: they are found by their size and the checksum in the list, and then unpacked and compared.
- **What an earlier version has** is left out of the group, but its bytes were still in memory while that was packed. A copy that was made one byte longer at its front began in there, and a file came out wrong, without a word: in 3 of 96 runs of
  the test that ends the program at any moment, which found it by its many rounds alone. The same could happen to a file that stays when versions are deleted. Now nobody copies from there, what is new is read back before it counts, and the fuzzer has a disk that puts down
  something else than it was given.
- **Bytes between the slices of a picture** made whole groups useless for comparing: to restore these 12 bytes somebody tried to make the whole packed stream again, for which contents of other groups were needed. Such a failure is silent, it only takes room. So it is
  worth a look why something is stored that should be known.
- **Packed files** are opened if they are the best of all that a group has. When a snapshot looked at 64 MB at a time instead of the whole group, it was 3 % larger.
- **What is in packed files** has fingerprints as well, from 64 KB on, and is looked up like a file of its own. 60 packages of .NET (110.0 MB) in one version, and in the next one beside them all that is packed in there, as 313.5 MB in files: with `-3` that adds
  1.46 instead of 53.4 MB, and 3.55 instead of 52.4 MB if the files come first. `-2` leaves most of these packages closed, so there it is 56.1 instead of 64.5 and 87.2 instead of 95.3 MB. The first version of a folder with nothing but packages takes
  2.49 instead of 2.38 s with `-3`, 0.65 instead of 0.59 s with `-2`.

## Images of drives

A volume of 8.59 GB with NTFS, made by Linux, with 5,715 files (1.12 GB) and a page file of 333 MB. 7.07 GB are free. As an archive the files take 360 MB.

- **The image** is a virtual disk of 1.62 GB, without free blocks and the contents of the page file, and takes 473.8 MB. The files lie on the disk as they came, and not sorted by what is in them. It takes 1.9 s.
- **The next one**, for which all of it is read again: 89 KB, in 4.5 s. In a smaller volume with some 25 changes (files with a line more, a new folder, a copy) it was 12 KB.
- **Opening what is packed** makes the first image smaller, 434.1 MB, but the next one adds 22.6 MB: what is made again cannot be copied, and whether a stream is opened depends on what else is in the group. So images stay as they are. To
  open them like files would take a way to copy from what is made again.
- **Free space.** Blocks of a virtual disk have 1 MB at least. What is free within one is zeros, which take no room, whatever was there before: noise in all free clusters makes the archive at most 100 bytes larger (`volumes_come_back`).
- **Who says that it is right.** 7-Zip finds 612 of 612 files and folders in the virtual disk as they were, with clusters of 512, 4,096 and 65,536 bytes. With sectors of 4,096 bytes, which it cannot read in the original either, ntfs-3g does. Windows opens the disk, says the
  same about its size and its sectors, and copies it into another one with the same contents.

## Photographs

Measured on the 36 photographs of `media` (29.08 MB, 28 baseline with a mark after every row of units and 1 bit per dot, 8 progressive; two of them twice) and,
to check it, on 765 pictures that belong to programs of a PC (74.7 MB, 81 progressive). Lepton is Microsoft's port to Rust. "Of the scan" is without
the heads of the files.

| | 36 photographs | 765 others | one thread, pack / unpack | 32 threads |
|---|---:|---:|---:|---:|
| 7-Zip -mx9, Furl 1.4 -3 | 25.54, 25.57 MB | | | |
| Lepton | 21.65 | 59.97 | 7 / 6 MB/s | 55 / 60 |
| Furl's own coder, every picture by itself | 20.38 of the scan | 57.44 of the scan | 7 / 8 MB/s | 138 / 156 |

Whole archives at `-3` against 7-Zip `-mx9`, each unpacked again: the 36 photographs 18.72 instead of 25.54 MB (26.7 % less; two of them come twice), the 765 others 57.92 instead of 71.45 (18.9 %), and `photos2`,
which nothing was tuned with, 30.12 instead of 37.98 (20.7 %).

- **What it is made of.** Lepton's contexts with single adaptive bits, or symbols of four bits whose models are mixed? The first try with the latter, and three simple contexts for each, was
  already within 2.5 % of Lepton. What made the difference, in percent of the first 28: to know that the last number of a block is not zero 1.2; the size and sign of the edges
  (coefficients of the first row and column) from the neighbours' borders 2.3; the mean from both borders and seven neighbours with a filter that tunes itself 3.1; to code the inner
  numbers first, so that the guesses for the edges know them, 1.1; more neighbours in the block itself 0.5.
- **What hardly matters:** finer classes for large numbers 0.05 %, another rule for how quickly models learn 0.3, weights that learn at every symbol instead of every eighth 0.1 to 0.2, the
  second component as a neighbour of the third 0.1.
- **Fewer models.** One model for each symbol instead of three or four: 3 % larger for the first set, 5 for the second, whose pictures are small, and only a third quicker.
- **The file's own pairs** of run and size, the 15 most frequent as one symbol, with what the neighbours have from there on as context: 78 % of the first set and 84 of the second,
  against 70.5 and 77.9 %, with a little more than half as many symbols.
- **Parts.** Cut into parts of 256 KB that know nothing of each other 1.3 % larger, of 600 KB 0.5 %. Small pictures that share a block: 0.6 to 0.9 % smaller.
- **Progressive pictures.** All 89 were written exactly as libjpeg does it: runs of ended blocks as long as possible, and nothing else has to be remembered.
- **In step.** Silesia has four small JPEG pictures inside of `mozilla`. Taking them out made the archive 1.4 % larger at first, because all numbers of 16 bits behind them moved by an odd
  number of bytes. With other bytes behind a picture that fill it up to a multiple of 16 nothing is lost.
- **Pictures that are nearly copies.** `go` has 26 small variants of the same few pictures. No lane sees a photo, so whatever repeats one was stored twice, and the archive grew: `go`
  by 12,280 bytes (0.06 %), `go.tar` by 26,263 (0.13 %). The search for repeats knows all of these places already, also those that it leaves to LZ. A photo of which copies fill more than about a fifth
  is left to them now, and the copies are taken: `go` -15,008 bytes against no models for photos at all, `go.tar` -14,160, and `photos2` 74 KB smaller than before. Photos of less than 1 KB are
  left alone; with 3 KB as the limit `go` and `py` lose some kilobytes, with 256 bytes `silesia.tar`.
- **What slows it down.** 350 ns for a block of 2.5 bytes, one third of it in models that are not in the first cache. Four times the memory for the rows above, or half of it, made no
  difference; to swap 16 KB for every unit made it a third slower.

## Sound

Up to version 1.4 a filter that tunes itself predicted samples of 8 and 16 bits; everything else was no sound. The 17 longer stereo sounds of `media` (10.8 MB, 16 bits), as they are and
turned into other formats, and the sets with most sound in them:

| MB | 1.4, -2 | now | 1.4, -3 | now | thought possible |
|---|---:|---:|---:|---:|---:|
| 16 bits | 3.53 | 2.75 | 3.49 | 2.74 | |
| 24 bits, the lowest 8 noise | 12.03 | 8.22 | 11.74 | 8.21 | 8.89 |
| 24 bits, the lowest 8 zero | 6.41 | 2.73 | 5.20 | 2.70 | |
| floats made of the 16 bits | 5.79 | 2.71 | 5.52 | 2.70 | 3.49 |
| floats made of the 24 bits | 11.87 | 8.23 | 11.40 | 8.21 | |
| floats made of the 16 bits, at another volume | 7.52 | 2.71 | 6.75 | 2.70 | |
| `media` | 31.50 | 30.19 | 24.48 | 23.24 | |
| `media.tar` | 32.67 | 30.29 | 24.87 | 23.24 | |
| `wav`, 196 sounds of programs, not used for tuning | 32.79 | 25.44 | 31.09 | 25.29 | |

- **A quicker step.** The filter for pictures learns too slowly for sound: with a step of 0.08 instead of 0.04 the 16 bits took 1.4 to 1.6 % less, `media` 0.26 %. The next point has replaced that.
- **Least squares.** Sounds of programs are full of clean tones, which a filter that tunes itself follows badly: neighbouring samples are so alike that most of what tells them apart gets hardly any weight. To
  solve for the best 24 weights again and again, from the products of all inputs, made the 16 bits 14 % (-2) and 18 % (-3) smaller at once. Good constants made 3.7 % more of the sounds in `media`: what is older has to be
  forgotten much sooner than simulations had said (0.6 instead of 0.88 for every 64 samples), 100 on the diagonal instead of 0.5, and a step of 0.05 for the small filter behind it, which gets what the
  first one leaves.
- **How often to solve.** After every 128 samples instead of every 64 archives are 0.04 % (`media`) and 0.11 % (`wav`) larger, and packed 6 to 9 % and unpacked 7 to 10 % quicker. After every
  256, as it is now, `media` gets another 0.15 % larger and `wav` 0.05 % smaller, and both unpack 5 % quicker, which `media.tar` needed to keep up with zstd at `-2`. From 512 on nothing gets quicker any more. What is older counts 0.2 times as much then; 0.1, 0.3 and 0.45 make 0.04 to 0.2 % more in all.
- **What that costs.** With a solution every 128 samples one thread packs 66 MB of 16 bits in a second and unpacks 75, of 24 bits 76 and 93, of floats 106 and 129. A sample took 104 cycles to pack and 84 to unpack before; with a solution every 64 samples it was 145 and 129. Most of the sums need not be added up: the products of two inputs are nearly those of
  their predecessors, but for the first and the last. That is only quick when the sums lie along the diagonals, so that nothing has to be read again right after it was written. To solve for both
  lanes at the same time, row by row in turns, brought nothing; to move the equations around instead of building them where they are used took 1.6 times as long.
- **Did not pay:** more on the diagonal for sounds with larger errors (-0.03 % on noise, +0.05 % on others). In a simulation 48 inputs instead of 24 gave 0.1 %, and a second filter with 256 inputs 1.1 % for
  about 70 more cycles per sample. Contexts relative to the usual size of errors: 0.04 to 0.1 % for sound, but `mr` 0.2 to 0.3 % larger, so pictures do without.
- **24 bits and floats.** Of larger samples the upper 24 bits are predicted. Floats become whole numbers when they are doubled often enough; where they are not, all of them are often multiples of one number, because somebody
  has changed the volume or divided by 32,767. The smallest distance between two of 8,192 sorted samples gives a first idea of it, and every sample narrows it down. What does not fit goes into a list: without that, the
  44 bytes in front of a sound were enough to spoil it (227 KB instead of 87 for one of 425).
- **Heads instead of guesses.** What a WAV or AIFF file says about its samples is right, and where they end nobody could guess. That made `wav` 11 % (-2) and 7 % (-3) smaller, `media.tar` 4.9 % at -3, where several sounds
  had shared a piece. At `-2` known sounds are packed as such without a trial: to ask for every piece took time and gave 0.8 % more. At `-3` LZ has to
  need less than a quarter of what the numbers do in the sample, which a pure sine wave in `py` does; before, `wav` was 0.8 % larger at `-3` than at `-2`.
- **Guesses are dangerous.** `bigfolder2`, a toolchain with its object files, became 0.33 % larger at `-2` and 0.24 % at `-3`: tables and debug information look like samples of three bytes, 40 KB from the middle of a megabyte even prove it, and
  the rest of the megabyte is something else. A guess at larger samples now has to beat LZ on a sample made of eight stretches of 8 KB from all over the piece. It loses none of 52 sounds without heads
  (60.1 MB before all of this, 37.5 now), and hardly anything is left of the growth. Three stretches of 16 KB were not enough, neither for the one nor for the other.
- **A cheap look first.** To try 22 layouts on every piece took 0.5 ms each time. The highest byte of a sample differs much less from the one before than a lower byte does. That rules out nearly everything in two microseconds.

### Borders and ties

Found on the way, while asking why some sets grew:

- **Files inside of TAR files** have borders as well. Pieces end there now if they are 256 KB or larger, as they do at files in folders: `silesia.tar` 0.16 % smaller at `-3`.
- **No trial across files.** One trial decides about 4 MB of neighbours. When it was half of `osdb` and some crumbs of `samba`, both went the wrong way. At `-2` no trial goes beyond the border of a file of 1 MB or more: `silesia.tar`
  -1.1 %, `e-dll` -2.4 %, `packages2` +0.06 %, `bigfolder2` +0.04 %. With 2 MB as the limit `bigfolder` was 0.1 % larger, with 8 MB `silesia.tar` 0.4 %. At `-3` it does harm (`packages` +0.16 %), because LZ sees everything there
  and loses what goes elsewhere.
- **A sample says little about data that repeats itself.** Import libraries shrink to 3 % in 128 KB, sorted a little better than with LZ, but LZ has all of them in its window at `-3`. If less than a tenth is left, sorting has to be ahead by 20 % there instead of
  3: `packages2` -0.55 %, `packages` -0.09 %, `wav` -0.30 %, `bigfolder2` -0.07 %, `py.tar` +0.03 %. With 40 % `py` lost 0.2 %.

## Looking for mistakes

- **Sizes say nothing about archives.** Copies of previews in photographs came from the wrong place for a day, in every archive of the 36 photos of `media`. Tests, fuzzer and all comparisons of sizes passed: test photos
  had no previews, and `tools/sizes.py` never tested what it had made. It does now.
- **Pages that nobody may touch** behind every block of memory (`tools/fuzz.py --guard`) take 1.5 to 4 times as long. Not with an allocation of its own for every block: 130,000 of them kept Windows busy for minutes after the program had ended. All
  blocks lie in one reserved range of a terabyte instead, and no place is used twice.
- **`cdb` makes up crashes.** With the debugger of the Windows SDK (10.0.22621.755) on Windows 10.0.26300, one run in 64 to one in 8 died while it packed a single picture, whatever the build, the released 1.4.1 as well, always with contents in memory that belong to another thread. A program
  of 60 lines without any of Furl, in which every thread fills memory of its own and looks at it, is right 160 times out of 160 by itself, and never in 160 runs with `cdb`: the upper halves of AVX registers of new threads get mixed up. With a
  debugger of 60 lines in Python that only passes events on, 1,072 of 1,072 runs were good. What only dies there is no mistake of Furl.

## The program in front of self-extracting archives

`Furl.sfx` is Furl's own small window with the decoders. Every such archive has it inside, so its size counts: 7-Zip's has 214 KB, WinRAR's 481 KB.

- The decoders alone, with what every Rust program has: 1,049 KB optimised for speed, 992 at level 2, 806 for size (`s`). For size they unpack up to 6 %
  slower, because the hot loops are written out anyway. The rest is as small as possible (`z`): 66 KB less than with `s`.
- All of the app in there: 4.1 MB. With every way to unneeded pages cut off where it branches: 2.0 MB, and 1.6 without settings on the disk,
  Explorer, dragging and the pages behind an open archive. Of these, 195 KB tell how to unwind the stack, 106 are what the models for programs
  begin with.
- A plain dialog of Windows would save about half a megabyte, but does not know dark mode, large screens or the roll.
- To pack the program itself, as some do, was not even tried: virus scanners take that for what malware does.
- Windows' `d3d11.dll` takes `dxgi.dll` from the folder of the program if there is one, whatever the linker has been told (`/DEPENDENTLOADFLAG`). So the
  graphics libraries are only loaded after the program has forbidden that. Tried with fakes of all 4,047 libraries of System32 beside it.

## Speed

- Stereo sound packed with either channel first: 0.3 % between them for single files, up to 30 % for a megabyte of a tar file. The filter that predicts
  sounds loses its balance at every header between two of them, and how soon it recovers depends on the order. `-3` tries both.
- The thorough way holds a group several times over: its bytes, the streams made of them, and what the search over the whole stream
  finds. 835 MB in groups of 256 / 192 / 128 / 96 MB: 131.03 / 131.19 / 131.66 / 131.67 MB in 5.6 / 4.8 / 4.8 / 4.8 s with
  3.1 / 2.0 / 1.8 / 1.6 GB of memory.
- With all processors busy, memory decides: tables that fit into the L2 cache, buffers that are used again, and few changes of
  the address space.
- Undoing a block sort is a walk through a table at random. With 16 threads and a block of 1 MB each, a table of 4 bytes per row
  makes them wait for the memory: 45 ms per block. In the packed one with 2 bytes it takes 18, with 8 threads 7 instead of 20. Alone,
  a thread is quicker with the large table (3.5 against 5.3 ms).
- A new page of a mapped file costs 2 microseconds with one thread and 25 with 31 that want one at the same time. So a single
  thread touches the pages of the output ahead of the others.
- To unmap 200 MB takes 10 to 25 ms, and several threads doing it at the same time take longer than one. In parts of 16 MB, each as soon
  as it is complete, it goes unnoticed. `MEM_DECOMMIT` of parts of a block does not run side by side either, `MEM_RELEASE` of separate
  allocations does.
- Destructors of `thread_local` objects run under a lock of the system, one thread at a time: 31 threads with a few megabytes each
  took 10 ms to end.
- Ways to get 10 MB of fresh memory in every one of 16 threads, together with a block sort that takes 23.3 ms in memory that is there
  already: touched as needed 30.5 ms, `PrefetchVirtualMemory` 30.4, `VirtualLock` 65.3, `MEM_RESET` and used again 25.2. So keep it.
- With all threads at work an eighth of the time goes into fresh pages. Most of that is the memory itself, which is busy; to have
  other threads touch the pages beforehand changes nothing.

## The graphics card

At `-3` more than half of the time that it takes to unpack text goes into undoing block sorts of 16 MB, and that is waiting for memory. A graphics card waits for thousands of places at a time. All of this with a Radeon RX 9070 XT beside a
Ryzen 9 5950X and 1.07 GB of text: 53 blocks with 803 MB of symbols.

- **What there is to gain.** Had undoing the sort no price but the two copies to the card and back, 1.69 s would become 0.79, with the files written 1.91 would become 0.90.
- **More starting points** were the idea to begin with. A block has 256, and the card needs thousands at a time to be quick. 1,024 of them make the archive 0.11 % larger, 4,096 0.54 %, at the level that is there for size. The
  processor gets a little from them, too: 1.38 s with 1,024 instead of 1.60, and no more with 4,096.
- **Steps of four instead.** From the table with the next row of every row the card makes one with the row four steps on and the four characters in between. For that every row reads three times at random, but none waits for
  another one, and a card is good at that: 0.7 ms for 16 MB. The walk takes a quarter of the time then, 5.5 ms, and 256 chains are enough. So the format stays as it is, and old archives get quicker as well.
- **One block** takes 0.8 ms to get there, 0.2 for counting, 0.2 for the first table, 0.7 and 5.5 as above, and 0.8 for the way back: 1.2 GB/s. With two to eight side by side it is 1.7 to 2.3, the first attempt made 0.68. That is far from
  the 100 ms that a card may be kept from the screen. If a block should ever take longer, the card gets no more of them.
- **How many side by side.** 3 GB with four places on the card: 1.15 times as fast as without, with eight: 1.6 times. A place takes 225 MB there, all together a third of the card's memory at most.
- **To open it takes 0.2 to 0.5 s,** as the driver compiles what it is given, and nobody waits for that: the processor has begun long before. As soon as the card is there it takes over blocks that still wait for their turn, the last ones
  first. Without that the first one came after 0.57 s, although the card had been ready for 0.37. To close it takes 0.1 s, which `furl.exe` leaves to the system.
- **Whether it is right.** A driver can be wrong, and the checksum of a file comes too late to do it in another way. So every chain has to end where the next one begins, and every character has to be there as often as
  before. That takes 19 ms for each block, in four parts. All blocks came back right, also with groups of 32 votes, which cards by others have.
- **What the processor does alone** got better by the way. 53 blocks were decoded side by side, longest part first, so all of them were ready to be unsorted at the same time, and most threads had nothing else to do from then on. Now one block
  comes after the other if there are more than the caches take at once: 6 % less time (15 and 7 pairs), 13 to 21 % at best. Few or small blocks keep the old order, which is better for them.

| Seconds, best / middle | before | without the card | with it | |
|---|---:|---:|---:|---:|
| 1 GB of text, tested | 1.78 / 2.20 | 1.86 / 1.99 | 1.21 / 1.28 | 1.5 times as fast |
| the same, files written | 1.92 / 2.57 | 1.74 / 2.07 | 1.18 / 1.26 | 1.5 |
| 3.2 GB, tested | 4.75 / 5.74 | 4.44 / 4.94 | 2.59 / 2.61 | 1.7 |

(In turns, every run a new process, on a PC with other things to do. The last column compares the best with those without the card.)

It was to be kept if unpacking as a whole became 1.25 times as fast. That is so from about a gigabyte of text on. Below 700 MB of symbols nobody asks the card, as it would hardly be there in time. The price is 0.3 GB more memory in use, and 2.2 GB
more that Windows counts as given away, so it has to be there: with less than 4 GB left the card stays out of it. Only cards with memory of their own are asked, as graphics that are part of a processor share its memory, which is
what everybody waits for.

Not tried: the sort itself while packing, and other codecs. Their models adapt after every symbol, so that they cannot be cut into thousands of chains without another format.

## Linux

- **Which C library.** A program with musl starts everywhere but cannot load libraries, so it could not open the archives of others. One that is built on
  Ubuntu 24.04 in the usual way wants glibc 2.34 and does not start on what is older. So it is linked against stand-ins: libraries that have nothing but
  the names and versions of glibc 2.17 in them, made from a list. That takes neither a C compiler nor a Linux, so `build-linux.sh` works on Windows as well. The
  program has 3.8 MB, the package 1.8, and runs on Ubuntu 14.04 (glibc 2.19) and 24.04.
- **The same archives.** go, py, media, packages2, photos2 and silesia.tar at `-1`, `-2` and `-3`: all payloads are the same on both systems to the byte, and what one of them
  packs comes out of the other one with the same contents and times. So do ZIP, 7z and all kinds of TAR, archives with a password, and one that got its versions on both
  systems by turns.
- **How to say what only Linux has.** Rights and links fit into the upper half of the attributes, which was always zero, and only files whose rights are not the usual ones
  use it. A section of its own in the index would have made every archive different from one of Windows.
- **Files are read, not mapped,** as nobody can be kept from changing them. There are leases, but only for one's own files, and whoever wants to write
  to one waits for the holder. The tests use them, though, to keep a file from the engine.
- **An older libarchive** (3.7.2 in Ubuntu 24.04, against 3.8.9 in Windows) has peculiarities. If the format ISO is registered before TAR, a small TAR archive that ends in the middle
  passes for a complete one: so they are registered in its own order now. It writes ZSTD without a checksum, so Furl adds it (XXH64, one bit in the header and
  four bytes at the end). And it calls an entry with holes damaged if a folder comes before it.
- **A disk that is full:** `fallocate` takes everything there is before it says that this is not enough, and meanwhile nobody else can write anything. Now the free space is
  asked for first.

Time in WSL 2 and on Windows, on the same PC (Ryzen 9 5950X), best and middle of five runs, in seconds. A virtual machine is not a PC with Linux: `zstd -T0` takes 0.33 s
for silesia.tar there and 0.20 on Windows.

| | pack: Linux | Windows | test: Linux | Windows | extract: Linux | Windows |
|---|---:|---:|---:|---:|---:|---:|
| silesia.tar `-1` | 0.279 / 0.359 | 0.148 / 0.151 | 0.144 / 0.151 | 0.083 / 0.109 | 0.191 / 0.205 | 0.096 / 0.103 |
| silesia.tar `-2` | 0.444 / 0.463 | 0.292 / 0.297 | 0.280 / 0.288 | 0.209 / 0.225 | 0.296 / 0.338 | 0.198 / 0.209 |
| silesia.tar `-3` | 2.458 / 2.625 | 1.339 / 1.828 | 0.491 / 0.562 | 0.271 / 0.334 | 0.542 / 0.644 | 0.340 / 0.388 |
| go, 11,476 files, `-1` | 0.209 / 0.244 | 0.436 / 0.608 | 0.116 / 0.123 | 0.073 / 0.114 | 0.697 / 0.741 | 9.740 / 10.437 |
| py, 4,498 files, `-1` | 0.190 / 0.262 | 0.152 / 0.164 | 0.103 / 0.105 | 0.059 / 0.065 | 0.302 / 0.323 | 1.849 / 1.964 |
| py `-2` | 1.016 / 1.112 | 0.630 / 0.735 | 0.267 / 0.326 | 0.191 / 0.193 | 0.428 / 0.448 | 1.960 / 1.999 |
| media, 106 files, `-1` | 0.111 / 0.115 | 0.096 / 0.105 | 0.075 / 0.084 | 0.049 / 0.056 | 0.099 / 0.102 | 0.081 / 0.090 |

Whatever is in few files takes 1.2 to 2 times as long there. Thousands of small ones come out 5 to 14 times as fast, presumably because no virus scanner looks at them. For silesia.tar at `-1` the system
itself takes 2.4 s of all processors together, beside 3.1 s of Furl's own, with 60,000 fresh pages. Neither memory without pages of 2 MB nor a heap that gives nothing back (`MALLOC_TRIM_THRESHOLD_`,
`MALLOC_TOP_PAD_`) made a difference that shows in 6 or 7 runs. Where that time goes has not been looked into any further, and nobody has measured on a PC with Linux.
