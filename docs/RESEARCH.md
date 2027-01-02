# What was tried

These notes record what worked and what did not as the format evolved. Size changes are percentages of the archive made by the version used at the time.
The [compression dream sheet](DREAM-SHEET.md) lists what to try next and how to judge each trial.

Written while Furl was in C++ (up to version 1.1.1). The Rust version works the same way, and functions kept their names: `direct_encoder.cpp` is
`archive/direct.rs` now, `optimal.cpp` and `far.cpp` are in `codec/lz`. `tools/same.py` compared what two compilers made; now there is only one.

## Text

- The run coder behind the block sort is quick, but not close to what can be had, as it said here for a while: see [A coder that weighs](#a-coder-that-weighs-27-december). What PPMd is ahead by on markup and tables with a
  structure (up to 15% on XML) comes from contexts that a block sort does not have.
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
  with room to spare, and the second trial costs 2% of the time (`Coder::guess()`).
- Only repeats of 192 bytes and more are taken out before the sort. From shorter ones on the sort would be quicker (up to
  13% of the time of `-2`), but the result larger.

- **How much a trial needs to see.** A trial of the whole piece (2 MB at `-3`) chooses best, but a sixth of the time went there. 512 KB from the middle, and 128 KB for the
  trend, choose another way for 111 of 397 pieces of the packages and 2 of 32 of the C headers, which made both 0.4% larger: such a piece holds files that have little
  in common, and the trend was carried on to four times the sample, however large the piece was. The same 512 and 128 KB in 16 parts from all over the piece, with
  the trend carried on to its real size, choose like the whole piece in all 16 sets. By how many percent the ratio of both ways is off, for pieces of more than 700 KB,
  in the middle and for the worst tenth: 2.5 and 11 from the middle of the piece, 1.0 and 3.7 from all over it. With 384 KB some choices change (0.05 to 0.3%), with 256 it
  depends on luck. Archives keep their size, also of five more sets that had no part in this (sources of Go and Rust, documents), and packing takes less time: 11 to 16% for
  Python's source code as folder and tar file, for headers and Go, 10 to 14% of the processor time for Silesia.
- **In two steps.** Three ways to try at `-3` made these trials a third of all processor time. 128 KB, again from 16 places, choose like 512 in all but near ties: of 387 pieces in four sets four went another way, and in all four the two best ways were less than 4% apart.
  So the large sample is only taken where a way is still open (`is_open()`; that counts what LZ may find beyond the sample). One folder came out 0.32% larger all the same, because changing the way seemed to pay for a few pieces and did not: with 35,000 instead of 25,000 bytes as the
  price for that all 36 sets are as small as before. At `-2` the higher price makes samba 0.73% larger, so that level keeps the lower one. Packing takes 6 to 12% less time, and 1 to 15% less memory. Not worth it: 256 instead of 512 KB for the second step (3% less time, one set 1.9% larger), and its three ways
  side by side (2% less time, 6% more memory).
- **At Ultra** foretelling is so far ahead for text that 64 KB, and 256 where it is close, choose as before in all 194 sets but one of 157 KB. Packing takes 5 to 37% less time. Without the second look webster goes the wrong way (10% larger). At `-3` the same would make one set of XML 3% larger, for 3 to 6% less time.
- The same for the small trial of `-2` (128 KB) changes nothing for most sets, makes JSON 0.55% smaller, JavaScript 0.5% and the documents of Rust packages 0.3% larger. These
  are near ties. So that level keeps its sample from the middle.
- What single pieces really cost when they go the other way shows that LZ is better for headers than even the trial of the whole piece says, by 10 to 20 KB per megabyte: they repeat
  each other over many megabytes. Still, the choices were wrong for only 7 of 311 pieces in twelve sets, and only three of these cost more than 3 KB (3, 9 and 23), so that is not worth more effort.

### What samples do not show (30 December)

Ultra made three of 476 sets more than 0.3% larger than Maximum: Wikipedia (`enwik8` 5.5%, all of `enwik9` 4.8%), a folder of music scores (2.5%) and libraries for RISC-V (0.6%, their search for repeats was a quicker one). Samples had told it to foretell these texts. How often samples are right shows if all of the text really goes both ways, foretold
and as Maximum does it. Size of the first against the second:

| Text | in samples | in fact |
|---|---:|---:|
| `enwik8`, prose | 0.92 | 1.08 |
| 3D models in ZIP files (3MF) | 0.59 | 1.04 |
| 17 MB from a compiled project | 0.88 | 1.26 |
| Logs, 135 MB | 0.57 | 0.92 |
| Points of a 3D scan, 43 MB | 0.61 | 0.98 |
| Source of Linux, 108 MB | 0.73 | 0.92 |
| Python, 68 MB | 0.83 | 0.95 |

Samples see neither what comes again far away nor what sorting makes of 16 MB at a time, while foretelling only has 4. No lead in the samples was large enough to be safe. So Ultra does both, and then knows what each piece costs each way. If the better way for each promises half a percent, all of it is packed once more.

- `enwik8` 24,452,003 to 22,666,612 bytes (Maximum 23,176,485), `enwik9` 209,864,194 to 196,477,161, music scores 408,054 to 377,292, map data 2.8% smaller. All others stay as they are, within 0.1%.
- Packing takes longer: 18% for the packages, 30 to 55% for mixed folders, 70 to 85% if nearly all of it is text. Unpacking takes half the time for prose, as most of it is sorted now, and as long as before for the rest.
- Both ways one after the other: side by side they are done no sooner, for they need all threads anyway, and take up to 270 MB more memory.
- *Not worth it:* all of the text sorted, and all of it with LZ (nearly twice the time for Silesia, and nothing gets smaller).

### A coder that weighs (27 December)

(Version 5 of the format, only Ultra.) A much stronger model, with more contexts and two passes, had gained 0.7% at some time, so the run coder passed for good. But of the very same text, sorted in one piece and without replacing words, it makes 4% more than bsc: 2,351,901 bytes of `sil-dickens` against 2,259,134, and 1,022,096 of
`sil-reymont` against 982,364. The model was not too weak, it had mixed probabilities as they are. Now eight of them are added up as logarithms, with weights that learn, for each bit of the next letter (`codec/weighed`). Tried on seven recordings of what stands behind the sort, against the old coder:

| | |
|---|---:|
| Is it the letter that came last, or the one before that, ... one after the other | from -4.8 to +4.0%. Where words are replaced by codes that takes 12 to 16 questions for a letter |
| Bit by bit, with twelve contexts and what the last sixteen letters say | -3.7% |
| Only statistics that forget at six speeds | not even half of that |
| **The seven that a search found, among 28 contexts and all speeds** | **-4.1%** |
| ... and an eighth, the letter before the last two | -4.1 to -4.2% |
| ... with half of the probability from what came of such ones before | -4.3% |

- One of the eight forgets nearly at once: without it 0.9% is lost, more than with any other. Slower than 1/30 none needs to be, and 12 bits for a probability are enough.
- No list of the last letters is needed. Their rank only chose weights, and a pattern of which ones are alike does the same.
- Rows of logarithms, as for [programs](#programs-and-records-bit-by-bit), lose 0.5%, because close to the middle they learn as quickly as in the beginning, however much they have seen. With a count for each row it is 0.1%, and a third less work.
- For the length of a run three opinions do: by the letter, by how long its runs usually are, by the last two lengths.

17 recordings of `-3` get 4.4% smaller, from 2.0 to 6.7%. It takes 225 cycles for a letter instead of 37, so `sil-dickens` unpacks in 0.16 s instead of 0.04, still as quick as text that is mixed. Samples are coded with it as well, so whoever chooses between sorting, LZ and mixing sees what comes out. What samples say
about sorting had counted 2.5% less than that against mixing. With this XML came out 7% larger, with 2% more `sil-webster` 10%, and from 1% less to 1% more none of 59 sets changes by even 0.05%. So it counts as it is now. To let mixing win more easily instead looked just as good for the sets that were used
for choosing, but not for the others: `e-svg` got 2% larger.

**Text with filled lines.** 85% of the line breaks within the paragraphs of `sil-dickens` stand exactly where a line of 68 letters is full. To take them out and put them back would save an estimated 2.5 to 3% for books, 0.5 to 1% for documentation, and next to nothing for source code. Not built.

## Mixing contexts for text

At `-3` text is 71% of the archive of go and 86% of py's, and there LZ is no better than 7-Zip. Can every byte be foretold by a dozen contexts at once, at a speed that keeps unpacking ahead of
7-Zip? Tried in a program of its own, on the blocks that the lab has recorded of `-3`, words already replaced. Percentages compare with what `-3` made of the same text. All
decisions were made on samba, a quarter of go and a sixth of py and of go.tar, so only the last two rows had no part in them. That program was `experiments/mix`, until it had nothing left to say that does not stand here or in
`codec/mix`: a coder bit by bit as a measure (`m1`), the two questions with floating point numbers and every choice open (`m3`, `m4`), the same with vectors (`fast`), and what became the codec (`lean`). It is in the history up to 54cf738. Two of its tools are worth remembering for
the next kernel: one stops a thread every now and then and notes where it is, the other runs single steps for 600 of every 100,000 bytes and counts how often each instruction runs.

| | text | in one piece per 4 MB | in up to 32 parts | packs / unpacks, 32 threads |
|---|---:|---:|---:|---:|
| py | 68.6 MB | -15.3% | -14.4% | 0.51 / 0.53 s |
| py.tar | 70.2 MB | -15.2% | -14.7% | 0.57 / 0.50 s |
| go | 76.7 MB | -16.0% | -15.3% | 0.53 / 0.49 s |
| go.tar | 74.8 MB | -16.9% | -16.3% | 0.51 / 0.48 s |
| samba | 12.3 MB | -16.5% | -14.7% | 0.29 / 0.28 s |
| headers, HTML, JSON, Python, CSS | 3 to 32 MB each | -25, -19, -20, -19, -19% | -24, -18, -20, -18, -19% | |
| documents, C# and scripts, JavaScript, SVG | 4 to 16 MB each | -13, -8, -5, -5% | -12, -2, -3, **+7** % | |

These times are for the text alone, in memory. At that moment other programs kept half of the PC busy, and 7-Zip took 0.68 to 0.74 s to unpack all of py.tar to the disk. One thread needs 95 to 160 ns for a byte in either direction, 3 MB of memory, and keeps 63% of its speed when
the other half of its core does the same. The text of py.tar takes 0.96 s with 16 threads, 1.34 with 8 and 2.80 with 4, so on a small PC 7-Zip, which hardly uses more than one, unpacks sooner.

- **How it works.** Twelve contexts (two to five bytes, the word, the shape of the line, the column, what stands above, and pairs of these) remember the last two bytes that came after them, and how often the last one came in a
  row. First question: is it the byte that has come most often in a row? 67 to 77% yes, in 0.35 bits each. If not, the byte comes in two halves, foretold by eight tables of logarithms that only learn from such bytes. Their weights learn, and so do bonuses
  for bytes that contexts remember. A quarter of all bits are answers, three quarters halves. A mixer that goes bit by bit as in lpaq (six orders, word, column, match, 700 MB for a block) made 14 to 17% of the same text, thousands of times slower.
- **Lines known a byte early.** The hash of a context leaves out the last byte, which then chooses within the line. So lines can be fetched before they are needed, and all contexts are known at once in one vector. That costs 0.9%, contexts
  that suit it bring it back.
- **What the parts are worth** (left out alone): the second remembered byte 0.9%, four of the contexts together 0.8, weights of the question chosen by the kind of the last byte and of the guess 0.85, a second set chosen by the length of a match 0.3, the
  guess that was wrong as a context for the halves 0.7 (nothing else was as cheap: a table without a hash), three more such tables 0.8, two bytes for what has come only once instead of a slot of its own 0.6, bonuses 2.0. Twice the memory for contexts brings 0.6%
  and takes 16 to 37% longer when all threads are at work, half of it for contexts and tables costs 1.1% and saves 2 to 12%.
- **What was not worth it.** Weights that have learned from other texts beforehand 0.1%. A beginning that all blocks know, made of pieces from everywhere: 0.1% for blocks of 4 MB, 0.6% for blocks of 2 MB. Probabilities mixed as they are instead of their logarithms: 4% worse. Weights that do not
  learn: 1.2% (bonuses) to 3% (question) worse. A second question for the second guess: no better than bonuses. Copies from before the block, whose bytes are not known while it is being restored: 0.3 to 0.8%.
- **What takes the time.** 690 instructions for a byte, 40% of them for the 22 to 30% of bytes that the question does not find. Tables that always fit into the cache would save a fifth. Otherwise no single instruction waits for long, so nothing but fewer of them helps when all
  threads are at work: what fits into one vector costs little, everything that is done one by one costs much. In matches of 64 bytes and more one question stands for 16 bytes, which saves 4% of the time for 0.1% of size.
- **Blocks have to take equally long.** With parts of the same size the slowest one took 0.60 s and the average 0.34. Now a table of the last four bytes counts beforehand how often it is wrong, and each such byte counts as
  much as 15 others: the whole py.tar went from 0.81 to 0.49 s.
- **Against the block sort.** Prose stays with sorting: dickens +4.7%, webster +4.0, reymont +16.8. All that has a structure does not: XML -23 and -11%, headers -34, JSON -21, JavaScript -8, nci -0.6.
- **Against LZ** it loses what comes from other blocks. SVG and minified JavaScript live from that, so somebody has to choose for them.

- **Where it pays** (27 December). What `-3` makes with other margins against sorting and LZ, archive and time to test it, compared with the 5% that it has:

  | margin | 8% | 12% | 16% | 22% | no mixing |
  |---|---:|---:|---:|---:|---:|
  | py | +0.9%, -6% | +2.6, -18 | +8.7, -48 | +10.2, -52 | +13.4, -69 |
  | go | +0.4%, -8% | +0.9, -10 | +0.9, -10 | +9.1, -51 | +12.1, -73 |
  | py.tar | 0, 0 | +0.4, 0 | +1.8, -10 | +8.9, -42 | +12.2, -67 |
  | JSON, headers, XML | 0, 0 | 0, 0 | 0, 0 | 0, 0 | +23 to +31, -77 to -84 |
  | C# and scripts | +1.9%, -81% | the same | the same | the same | the same |

  There is no margin that saves much time and little size: nearly all text that is mixed saves far more than 5%. C# and scripts are the one set where 8% would be the better trade.
- **Threads.** `dev` and this branch at `-3`, seconds to unpack to a RAM disk: py 0.59 / 1.79 with 4 threads, 0.45 / 0.95 to 1.38 with 8, 0.40 / 0.69 with 16, 0.43 / 0.77 to 1.0 with 32; go 0.92 / 2.14, 0.91 / 1.15, 0.95 / 1.08, 0.94 / 1.10. So on 4 cores such a folder takes up to three times as long as without
  mixing, and with 16 threads less than with 32. To let only 14 to 28 blocks mix at a time helps nobody for certain: between 6% less and 19% more time. 24, 20 and 16 blocks instead of 32: 0.3 to 0.7% smaller and up to 18% slower.
- **Less work for a byte.** A sampling profiler shows no place that everybody waits for: about 860 instructions for a byte of py, two in a cycle. Of 87 ns for a byte 46 go to guesses and 41 to those that were wrong. Fetching the lines of the next byte still earlier: nothing. Four of the twelve contexts less: 0.07 to 0.15% each;
  one of the eight tables for halves less: 0.24 to 1.8%. Strides through matches from 24 bytes on instead of 64: +0.6%, headers +1.9%, and 1 to 3% less time. Half the memory for contexts and tables: +1.1 to 1.6% and 14% less time with 32 threads, nothing with one. All of these are worse trades than what is there. The second guess is only right for 18 to 28% of the
  bytes that are not the first one, too few for a question of its own.
- **LZ and mixing in one block.** Repeats of 16 bytes and more from other blocks cover 3% of the bytes that are mixed, and those take 5.5% of the bits: 2.8 to 3.6% at most could be saved, before positions and lengths are paid for (1.2 to 1.6% with 32 bytes and more). Not enough for blocks that would have to wait for each other.

**Tried on 28 December, and left out:**

- To ask whether a byte is the expected one only if that is likely, and to code it in two halves otherwise. In a test bench that had made 1.3%. In the real codec it is 0.12%, with tables of their own for such bytes 0.30%, for three more branches in the innermost loop.
- To begin with something: every block starts with a model that knows nothing. With 64 KB of typical source code, markup and prose in front of it (16 KB in the program), 50 kinds of text get 1.6% smaller on average: 4 to 6% at 200 KB, below 1% from a megabyte on. That is not what CompressionAlgo is ahead with for little text.
- The coder that weighs, at `-3`: 1.3 to 4.4% smaller, but `silesia.tar` takes twice as long to unpack, and dickens four times.

## Programs and records, bit by bit

(27 December, version 5 of the format, only Ultra.) CompressionAlgo was 12% smaller than Ultra on average for 162 kinds of files ([below](#what-others-do-better-27-december)), and furthest ahead where Ultra still went through LZ: programs for phones, object files, Java classes, databases. The mixer for text as it is does not help
there: against LZ -4% for `x64`, -8% for `sil-ooffice` and `sil-osdb`, but +5% for `sil-mozilla`. So here is one of its own, `codec/foretell`. Everything was chosen on 44 recordings of what the lane for programs is given, from `tune` sets alone, first in a program that only
adds up what each bit would cost, then in the real one.

**What it consists of, and what each part brings.**

| | |
|---|---|
| Two kinds of memory: bytes that came after a context, and probabilities for each bit | without the first +7.1%, without the second +7.5% |
| Asking first whether it is the expected byte, always | +3.5% against never asking |
| ... only if that is likely, from 70 to 90% on | -0.5% against never asking, and one answer settles half of all bytes |
| Bit by bit, not half a byte at once from sixteen probabilities | -2.5% for programs, -4% for text |
| A match that goes on after a wrong byte | -1.6% |
| Three sets of weights that are added up and learn from one error; one alone | +3.9% |
| The third one by the byte before the last instead of the column | -0.7% |
| The strongest opinion makes the guess, no vote | -0.25% |
| Contexts found by a search, for programs and for records | -1.8 and -2.5%. Both searches ended with nearly the same ones, so there is one list |

No single one of its twenty contexts is worth more than 0.8%. Rows of probabilities are logarithms in a byte each, whose step depends on where they stand: 0.5% larger than 12 bits with a count, but half the memory, and a third fewer instructions.

**From the end to the start.** An instruction of four bytes, as ARM and others have them, says in its last byte what it does, and a number in its highest one what size it is. Read backward, that comes first and helps with the rest (an idea from the findings of CompressionAlgo). Mozilla's programs for
the Alpha get 5.3% smaller, tables of locales and models for games 4%, ARM 2.6 to 2.8%, programs by Intel and AMD nothing. All in all 0.98% if the better way is known for every block, and 0.93% if 16 pieces of 4 KB are tried both ways; 4 pieces of 16 KB find a little less. Only
the bytes within each word of 4 or 2 turned round: larger for nearly all sets, up to 38%.

**Memory decides on the speed.** With one thread it hardly matters how large the tables are. With 32 threads half of the time was waiting: every byte touches about twenty lines all over the tables, which would be more than 100 GB in a second, and the PC manages half of that. Fetching lines early gave 10 to 15%. What
helps are tables that fit into the caches:

| Tables for each thread | smaller than LZ | all 32 threads unpack |
|---:|---:|---:|
| 5.1 MB | 10.3% | 77 MB/s |
| 3.6 MB | 10.0% | 96 MB/s |
| 2.6 MB | 9.5% | 115 MB/s |
| 1.8 MB | 9.0% | 138 MB/s |

(Ten recordings of whole blocks, 1.5 to 47 MB.) So their size depends on how many blocks there are: 1.8 MB each from 20 blocks on, 7 MB for up to 7 of them, and less for small blocks, which gain 0.2 to 0.7% by large ones and need twice the time.

**What did not help.**

- A new context begins with what a shorter one knows: 0.4 to 1.5% larger. The others say that already.
- A second look at probabilities, by what came of such ones before: 0.05% for the answer, 0.07 to 0.45% for bits, the latter with a table of 4 MB.
- Weights to begin with, learned from other files: 0.3 to 0.8% for kinds that they had not seen, for 140 KB more in the program. Learned from the very file they would bring 2.7 to 3.7%.
- The rows of both halves of a byte side by side in 128 bytes: fewer lines, but they are used so badly that it is 1.2% larger.
- Rows without a mark, so that two contexts can share one: 0.7% larger. One place for each instead of two: 0.6%.
- The new way for text, with the contexts of the mixer: 3% larger than the mixer.
- An estimate by quick LZ, so that thorough LZ is not run in vain: it is 3 to 65% off. With the normal search it is off by 0.2%, in 60% of the time. So since 28 December Ultra leaves it at that, for blocks that stay with LZ as well: 0.01% larger over 162 kinds and 0.02% for large programs, for 3 to 10% less time to pack.
A quicker one first, and the thorough one only where it is close, would save no more: 12% of the time for 0.26%.

**A mistake that this brought to light.** The mixer for text was to share some code, and suddenly gave other sizes, by a few bytes. Two of its contexts can have the same slot, in long stretches of zeros. Then both counted how often it had learned, the count went to 16, and the 16th row of a table with 15 was what lay behind it. Unpacking did
the same, so nothing was ever lost, but as soon as anybody had moved that table, older archives could not have been opened any more. No released version has the mixer. `slots_learn_so_often_and_no_more` fails without the correction. No other codec looks up a table by a count that is not limited there and then.

### Calls in programs for ARM64 (27 December)

(Version 5 of the format, all levels.) Whoever calls a function says how far away it is, so everybody who calls it says something else. The filter for x86 (`codec/exe`) knows that, but left programs for ARM64 as they are, of which there are more and more: apps for phones, Macs, Windows on ARM. There
all instructions have four bytes, and two of them count from themselves: BL, a call, and ADRP, which finds the page of an address. Now their targets are written as they are (`codec/targets.rs`), only where code has been found.

| smaller by | `-1` | `-2` | `-3` | `-4` |
|---|---:|---:|---:|---:|
| libraries for Android and Linux (`so-arm64`) | 6.2% | 6.5% | 6.6% | 6.6% |
| Windows (`dll-arm64`) | 4.7% | 4.7% | 5.1% | 4.7% |
| Macs (`dylib`, half of it for Intel) | 2.4% | 2.2% | 2.4% | 2.1% |
| `packages`, which has some of them | 0 | 0 | 0.9% | 0.8% |

- **BL** brings five sixths of that, ADRP the rest. Jumps within a function (B) make it worse, 1 to 2%: how far away they lead is what repeats there.
- **In all of a file** instead of its code, as xz does it: 0.5 to 1% less, and data in between gets larger.
- **How code is found:** two thirds of 256 instructions have one of 62 values in their uppermost byte, and most calls around lead less than 8 MB away. Of 162 kinds of files only those that have such programs in them are touched. Two mistakes came up when all sets were packed again: outlines of letters in a
  PDF looked like 2 KB of code (it takes 8 KB now), and programs that have not been put together yet, as `go` has them, where no call knows where it leads: they all say 0, and after the change each of them said something else (0.1% larger). Such code is left alone.
- **Both filters on one piece:** libraries of Windows have tables that the other one takes apart. At first a piece could have only one of them, and `dll-arm64` got nothing at `-3`.
- **ARM with 32 bits:** its own instructions 0.2% larger, the short ones (Thumb) 1% smaller. Not worth it. RISC-V spreads a target over two instructions: not tried.

## Values that come again far away

A table of 65,536 random values of 16 bytes, a million times one of them: `-3` left that at 100% and `-2` at 93 (7-Zip 19.4%), because nothing in 128 KB comes twice.

- **To notice it.** While the first look at a group is taken, eight bytes are remembered at some places that are chosen by what stands there (an eighth of all that is not text, one place in 256), and
  how many of them stand somewhere else in the group, more than 64 KB away. Lists of 12 to 64 bytes, with 1,000 to 400,000 values: 34 to 81%. Random data 0, photographs up to 2.1%, parts
  of Silesia that hardly shrink 4.1. Binary data in general has much that comes again as well (Silesia up to 49%, packages 45), but shrinks to less than half in the trial. So the limit is 5% for what is hopeless in the trial, and
  25% if half or more is left there: that is how lists look that have a number beside each value.
- **What it costs.** One place in 64 took 4 to 7% of the processor time for random data. With one in 256 the difference is lost in the noise: -0.2 and -0.8% for random data, +1.5 and -0.5% for photographs (41 runs in turns).
- **At `-2`** such pieces leave the usual blocks, which know nothing of each other, and go through LZ as one stream. The normal search took 0.15 s for 16 MB. As there is nothing else to be found, one look for
  eight bytes in every fourth place and the fast parser do as well: 0.07 s and 1% more. If there are numbers beside the values that makes it 49% larger, so then the normal search stays.

| 16.8 MB each | before `-2` / `-3` | now `-2` / `-3` | 7-Zip -mx5 | zstd |
|---|---|---|---:|---:|
| values of 16 bytes | 92.9 / 100% | 19.7 / 19.5% | 19.4% | 70.2% |
| values of 32 bytes | 95.5 / 100% | 20.8 / 20.5% | 19.2% | 78.4% |

## LZ

- The coder spends as many bits as LZMA's for the same choice of matches. What counts is the choice.
- A long match is best followed back to where it begins, and one of 17 to 63 bytes also offered to the position where it
  ends (`Finder`, `optimal.cpp`): together 2.3% at `-2` and 1.6% at `-3`.
- Several ways per position in the search: 0.26% at most.
- **Two goes for little data** (30 December). What literals and matches cost shows only while they are coded. In a large block that does not matter, in a small one it does: the first guess for a digit is 4.6 bits, where 3.4 are right, so the search took short matches instead of literals. Now a quicker first go finds out how often each kind of match
  comes, and what every byte would cost as a literal at its place, also those that became part of a match. The second go begins with that, and the shorter one counts. Over 309 kinds of files that makes archives 0.5% smaller at Maximum: 220 kinds get smaller, GPS tracks 7.8% and 3D Studio models 4%, and eleven larger, by 0.5% at most. Folders of a megabyte or two take 15 to 90 ms longer to pack, about half as long again, and nothing more to unpack. Large sets would only gain 0.0 to 0.4% (Freedoom 1.1%) for 6 to 64% more processor time, so it is only done up to 8 MB in all.
- Not worth it: a second pass (0.07%, and almost half of the encoder's time, so since 1.1.0 there is only one at `-3`, too), a
  fourth candidate (0.07% for 6% of the time), a table for 16 bytes (0.07%), prices for the low bits of distances (0.25% for a
  single kind of file).
- How many tables the search has, on 62 MB of source code with its words replaced, with 16 threads: two (3 and 5 bytes) 14.17 MB in
  187 ms, three (3, 4, 6) 13.97 in 229, four (2, 3, 4, 6) 13.95 in 259, eight 13.87 in 397. Four are the normal search now.
- What the search over the whole stream (`far.cpp`) looks for, on the same: repeats of 8 bytes 14.17 MB, of 6 bytes 14.10, of 6 and 12
  14.02, of 6 and 16 14.01, all in every second position. The six bytes in every position save another 0.4%, a third length 0.1%.
  (With the models of version 5 it is 0.1 to 0.25% for programs at `-3`, and nothing at `-2` and `-4`, which look at every second position now.)
- Half of what it finds says the same as the match one position before, and what is closer than 16 KB the block's own tables find
  as well. Without both, coding takes 7 to 13% less time for the same size.
- Nothing but a comparison of what both compilers make finds decisions that depend on the compiler (`tools/same.py`).

### A level of its own (27 December)

Foretelling text is worth 10 to 12% for source code, but takes whoever unpacks it several times as long. So it has a level for itself now, `-4`, and `-3` is as quick to unpack as before. RAM disk, 32 threads, the middle of 5 runs; one thread, a single run:

| | archive, MB: `dev -3` / `-3` / `-4` | pack, s | unpack, s | unpack with one thread, s |
|---|---|---|---|---|
| silesia.tar | 42.36 / 39.39 / 38.43 | 1.18 / 1.07 / 1.47 | 0.26 / 0.29 / 0.53 | 2.2 / 2.2 / 5.2 |
| py.tar | 17.84 / 17.35 / 15.46 | 0.94 / 0.96 / 1.34 | 0.20 / 0.19 / 0.56 | 1.4 / 1.4 / 6.0 |
| go.tar | 20.33 / 20.09 / 18.08 | 0.86 / 0.85 / 1.30 | 0.18 / 0.16 / 0.54 | 1.0 / 1.0 / 5.5 |
| x64.tar | 17.49 / 17.40 / 17.38 | 0.44 / 0.41 / 0.41 | 0.10 / 0.09 / 0.09 | 0.8 / 0.8 / 0.8 |
| packages | 110.1 / 109.4 / 105.6 | 5.6 / 6.0 / 6.3 | 1.8 / 1.7 / 2.6 | |

7-Zip `-mx9` unpacks py.tar and go.tar in 0.5 and 0.6 s, with one thread or with all, so `-4` needs about ten cores to be as quick, and four for silesia.tar.

- **Small folders.** Among 162 kinds of data (`wide`) HTML, JavaScript, CSV, SVG, Markdown and shell scripts got nothing at all from `-4`, though samples said 10%. LZ had a bonus of 7% because it finds more than a sample shows, and that was the same for a folder of a megabyte as for one of a
  hundred. Now it grows with the text that there is, from nothing to 7% at sixteen times as much as a piece, and the margin for mixing from 3 to 5% (`against_mix`). 14 kinds get smaller, by up to 14% (HTML 14.4, protobuf 14.1, CMake 13.6, JavaScript 13.0, CSV 12.7), none larger, and all
  the older sets stay as they are. A margin of 2% for all makes `sil-webster` 7% larger: the more there is of a dictionary, the better sorting gets. At `-3`, between sorting and LZ, the same rule gains nothing: 4 kinds smaller, 4 larger.
- **Programs.** `-4` hardly does anything for them. The mixer as it is, made for text, in blocks of 4 MB that know nothing of each other, on what LZ gets of programs at `-3` (operands taken out): x64 4.1% smaller, `sil-ooffice` 7.6, `e-dll` 1.6% larger, `sil-mozilla` 5.4% larger, which has
  many repeats far apart. So contexts made for programs, and matches from the whole group, promise more than anything else for this level.

### Models that count (27 December, version 5 of the format)

- All models of a block learned equally fast, by how far the block had come. Now each one counts what it has seen (`Rates`): a third of the way for the first symbol, then a quarter, and so on. The count stands in lane 0 of the model, which was always zero, so learning stays a few instructions. LZ blocks get 0.73% smaller, small ones up to
  3.5%, and whole archives 0.9 to 2.7% for folders of small files at `-1` and 0.4 to 0.9% for most sets at `-2`. Encoding takes 0.5 to 2.6% longer, decoding 2.2 to 4.5%; with the quick search of `-2`, where next to nothing is searched, 10%. There programs take 5 to 7% longer to pack for 1.5% less size, which leaves them well ahead of zstd. With that the split of models in the middle of a block, which this branch had before, is not needed any more: the whole byte before counts from the beginning.
- **Trials have to know that.** In a small sample such models look better than they are in the end, and prose went to LZ (dickens 8 to 9% larger). `as_in_all()` corrects it by the size of the sample, and in prose LZ has a handicap of 7%. For the quick trial of `-2` that only goes where numbers are compared with LZ: against sorting, a set gets 0.05% smaller by it and another one 0.22% larger. To carry the trend further for small pieces repaired the same, but made XML 11% larger.
- **How much is left in LZ?** A model of twelve contexts, far too slow to use, says what better predictions could save: 4.8% of the bits for literals in x64, 2.8 in py, nothing in samba; 5 to 7% of those that choose between literal and match, 1 to 2% of lengths, nothing of distances. All together 2 to 3%: the coder is near its limit. Of the bits of x64 at `-3`
  43% are distances, 37% literals, 11% lengths.
- Tried and left out: models that begin with what the whole group knows (0.2% even if that cost nothing); distances told as close to one of the last sixteen (0.27%; x64 0.3, py 0.55); the two bytes before as a context for the choice between literal and match (0.07%); columns of records as contexts (15% for the star catalogue, 1.4% at most for everything else).
- **Places in records**, measured apart: without them nothing gets smaller and eight of 36 sets larger at `-3` (packages2 0.14%, libraries 0.07, silesia.tar 0.03), two at `-2` (0.05%), at no cost in time that can be measured. They stay.
- **Numbers of four bytes are no records** (28 December). A comparison with 1.5.5 on all sets showed neural networks 0.6 to 0.8% larger. What agrees at a distance of four bytes does so at 8, 12 and all others up to 32, and one of these was ahead by chance: so everything was learned for each of 32 places instead of 4. Now a record
  has to say 1.6 times as much as numbers of four bytes do (between 1.4 and 2 it makes no difference). Neural networks 0.5 and 0.6% smaller at `-2` and `-3`, nothing else larger by more than 0.05% at `-2`. What it was not, though it looked like it: how quickly models begin to learn (0.08%) and how much of the byte before counts (0.13%).
- **What hardly shrinks is asked twice.** At `-2` a sample of which LZ saves less than a tenth goes to the quick codec, as strong coding brings photographs a percent at most. But floating-point numbers lose 6% there and 14 with LZ, and two networks in one folder came out 8% larger than with 1.5.5, by a hair's breadth in one sample. Now
  both are asked where 2 to 10% can be saved, and LZ gets it if it takes 3% less. Folders of photographs, packages and programs take as long as before.
- Of numbers that are nearly noise LZ makes 0.3 to 0.6% more with matches than without any: short ones that hardly pay. Not looked into.
- **Borders.** At `-3` a set of 70 MB of programs has too few blocks for 32 threads. 2 MB instead of 4 at least: x64 0.12% larger, 10% less time in both directions.
- What does not shrink goes out as it is, also from LZ: until now such a block could be 1.2% larger than its content.

## What others do better (27 December)

[CompressionAlgo](https://github.com/Dizzident/CompressionAlgo) foretells everything bit by bit and gets close to PAQ8px. `bench/compare.py --algo` measures it beside 7-Zip and zstd: the same files, everything unpacked and compared byte by byte. Below: Furl as of 6aa6f17, 7-Zip 26.06, zstd 1.5.7, CompressionAlgo d23bd23, 32
threads on a Ryzen 9 5950X with nothing else to do, everything on a RAM disk, the virus scanner off; the best of 7 runs for `-2` and zstd, of 4 for `-3` and `-4`, and a single one for the slow programs. It has no licence, so its code stays outside, and only its published findings were read. PAQ8px was not run.

| MB | before | `-2` | `-3` | `-4` | 7-Zip `-mx9` | zstd | CompressionAlgo |
|---|---:|---:|---:|---:|---:|---:|---:|
| e-dll: libraries of Windows, 31 files | 43.4 | 8.70 | 7.56 | **7.04** | 9.05 | 17.30 | 9.39 |
| x64: programs, 7 files | 72.1 | 19.49 | 17.39 | **16.57** | 20.50 | 31.68 | 17.72 |
| silesia.tar: a mixture, one file | 211.9 | 45.20 | 39.39 | **36.54** | 48.69 | 66.22 | 39.42 |
| py: Python, 4,498 files | 101.0 | 17.86 | 17.15 | 15.01 | 20.02 | 26.52 | **14.91** |
| go: source of Go, 11,476 files | 127.5 | 19.73 | 19.61 | 17.01 | 19.96 | 27.92 | **16.76** |
| e-js: JavaScript, 1,022 files | 30.2 | 5.48 | 5.46 | 5.18 | 5.52 | 7.37 | **4.92** |
| e-headers: headers for C, 3,306 files | 59.8 | 4.17 | 4.13 | 3.15 | 4.47 | 6.56 | **3.01** |
| e-xml: XML, 178 files | 21.2 | 1.06 | 1.06 | **0.82** | 1.18 | 1.65 | 0.83 |

| MB/s to pack / to unpack | `-2` | `-3` | `-4` | 7-Zip `-mx9` | zstd | CompressionAlgo |
|---|---:|---:|---:|---:|---:|---:|
| e-dll | 443 / 835 | 179 / 658 | 71 / 92 | 9 / 142 | 499 / 748 | 4 / 5 |
| x64 | 573 / 869 | 183 / 802 | 75 / 120 | 5 / 121 | 601 / 880 | 5 / 6 |
| silesia.tar | 858 / 1,394 | 229 / 800 | 104 / 203 | 5 / 161 | 918 / 1,087 | 7 / 6 |
| py | 188 / 276 | 125 / 258 | 76 / 126 | 5 / 64 | 202 / 104 | 5 / 6 |
| go | 202 / 152 | 160 / 152 | 94 / 103 | 6 / 37 | 117 / 55 | 6 / 7 |
| e-js | 193 / 290 | 138 / 277 | 36 / 49 | 10 / 67 | 209 / 124 | 5 / 6 |
| e-headers | 308 / 210 | 221 / 213 | 123 / 144 | 9 / 47 | 164 / 75 | 13 / 15 |
| e-xml | 241 / 460 | 206 / 432 | 67 / 115 | 14 / 187 | 392 / 271 | 12 / 16 |

| MB of memory to pack / to unpack | `-2` | `-3` | `-4` | 7-Zip `-mx9` | zstd | CompressionAlgo |
|---|---:|---:|---:|---:|---:|---:|
| e-dll | 217 / 205 | 293 / 202 | 330 / 157 | 472 / 62 | 76 / 16 | 976 / 775 |
| x64 | 363 / 338 | 396 / 332 | 455 / 260 | 762 / 98 | 99 / 16 | 1,136 / 884 |
| silesia.tar | 567 / 445 | 1,019 / 765 | 1,066 / 561 | 2,191 / 269 | 99 / 11 | 1,626 / 595 |
| py | 562 / 453 | 574 / 592 | 692 / 393 | 1,061 / 129 | 81 / 16 | 1,608 / 901 |
| go | 555 / 457 | 495 / 528 | 591 / 297 | 1,305 / 157 | 79 / 16 | 1,612 / 924 |
| e-js | 281 / 129 | 282 / 118 | 208 / 116 | 354 / 44 | 52 / 16 | 936 / 810 |
| e-headers | 259 / 194 | 249 / 191 | 257 / 164 | 623 / 73 | 75 / 16 | 978 / 785 |
| e-xml | 159 / 73 | 160 / 71 | 183 / 61 | 273 / 30 | 38 / 16 | 787 / 686 |

[All settings](../bench/2026-12-28-others.md), with `-1`, the default of 7-Zip and the strongest of zstd. CompressionAlgo is made for AVX-512: with it, programs are said to take a tenth of the time that they take here.

**162 kinds of files by themselves**, 468 MB together. How much larger the archives are on average:

| | than 7-Zip `-mx9` | than the better one of 7-Zip's LZMA2 and PPMd | than CompressionAlgo |
|---|---:|---:|---:|
| `-2` | -2.9% | +0.4% | +26.4% |
| `-3` | -6.9% | -3.9% | +21.1% |
| `-4` | -18.3% | -15.6% | +6.3%, and smaller for 36 kinds |

In the morning of that day it was 11.9% for `-4`, and smaller for 18 kinds. On the 155 kinds that were kept aside and never used to choose anything, `-4` got 5.4% smaller on average on that day, and none got larger at any level. In all, the 162 kinds take the same with both now (+0.1%). It was ahead most where it does something that Furl does not:

- **Little text:** 12 to 20% for some hundred kilobytes of source code, markup or settings. It weighs many more contexts for every bit, and that is what its 4 to 16 MB/s with 32 threads go into. The more text there is, the less of that is left: 5% for e-js and e-headers, 1% for py and go.
- **Packed in other ways:** pictures in GIF files (41%), which it unpacks and packs again, as Furl does [since the day after](#pictures-in-gif-files-28-december); base64 (28%, certificates 18%), which it turns back into bytes, [as Furl does now](#bytes-that-stand-as-letters-28-december).
- **Knowledge about one format:** programs for Android (24%), old models of games (125%, but that is 29 KB).

Furl is ahead for video that is cut (31%) or not compressed (18%), sound (21 to 24%), packages for .NET and Python (17%), and programs of Windows (4 to 9%).

**zstd** packs quicker than `-2` when nothing else is running and the disk is no obstacle: by 5 to 13% on five of the eight sets, with a seventh to a third of the memory, and its archives are 34 to 99% larger. `e-xml` even takes 88 ms instead of 54, because so little text goes through the thorough steps. Unpacking is quicker with Furl, except for `x64`, where it is a draw.
A day later most of that was made up for: see [below](#where-balanced-lost-its-time-28-december).

**7-Zip** needs less memory to unpack, 30 to 270 MB instead of 70 to 460 at `-2`.

### Where Balanced lost its time (28 December)

Measured against zstd on a RAM disk with nothing else to do, `-2` took 5 to 13% longer to pack on five of eight sets, although all 32 threads were there. The trace of what each does showed that a quarter to a half of them had nothing to do at times: in `e-dll` 43 of 97 ms, in x64 32 of 127, in `silesia.tar` 38 of 254.
Milliseconds to pack, the best of 7 and of 9 runs, zstd taking turns with Furl:

| | before | now | zstd | `-2` against zstd | MB of memory |
|---|---:|---:|---:|---:|---:|
| e-dll | 98 | 87 | 87 | the same (was +13%) | 217 / 241 |
| x64 | 126 | 115 | 126 | -9% (was +5%) | 363 / 322 |
| silesia.tar | 247 | 238 | 232 | +3% (was +7%) | 567 / 550 |
| py | 538 | 517 | 499 | +4% (was +8%) | 562 / 502 |
| go | 631 | 604 | 1,099 | -45% (was -42%) | 555 / 544 |
| e-js | 156 | 143 | 142 | +1% (was +8%) | 281 / 235 |
| e-headers | 194 | 183 | 359 | -49% (was -47%) | 259 / 248 |
| e-xml | 88 | 79 | 55 | +44% (was +63%) | 159 / 91 |

What helped:

- **The order in which work is handed out.** What becomes of most data depends on short trials, and these waited behind long blocks that had taken all threads a moment before. Now the trials are in the queue first, and an eighth of the threads only does what is urgent as long as there are steps that wait for each other (`Pool::keep_some_free`): 3 to 6%.
- **How long a block takes.** The longest go first, so that all threads come to an end together. Fitted to 700 measured blocks, LZ turned out to take 1.5 times as long as had been thought. And in the file a block lies where it is almost certain to be ready: one that is late holds up all others behind it, one that is early only itself.
  With the middle of what was measured `packages2` had taken 5% longer, as a single block kept 90 MB waiting.
- **Smaller trials for text.** 64 instead of 128 KB, and an even smaller one for the trend, choose another way for 11 of 194 sets: +0.01% in all, +0.03% on average (samba +0.9%, JSON -0.7%). For the most part this is a wait of all threads at the same time.
  The data that had been kept aside told the rest: one of its 155 kinds got 10.7% larger. A small sample is wrong now and then, and where there are only one or two pieces that is all there is. That was the reason for the next step: [little text goes all ways](#little-text-goes-all-ways-28-december).
  A second look where two ways are close, as at `-3`, would help as well, but takes the time back, as all threads wait for whoever has to look twice.
- **One look less.** The search over the whole stream looked at every place for six bytes if there was not much. At every second place `-2` finds as much within 0.07%, 1 to 7% sooner, and with up to half the memory. At `-3` that would cost 0.1 to 0.25% for programs, so it stays there.
- **The memory of the filter for programs.** It is 20 to 28% quicker by itself now (starts of instructions found with one look instead of a search by halves, the lists of jump targets in one register each, four streams coded at once because every symbol waits for a division), and with 32 threads that made no difference at all. What counted there was
  that each thread fetched 5 MB of new memory for it. Taken from the pile of the task, the next step gets the same pages: 8% less time at `-1`, 6 at `-2`, a fifth fewer page faults, 6 to 18% less memory for large sets and 11 to 14% more for small ones.

What did not:

- Smaller blocks for LZ, so that 32 threads have something to do instead of 15: 1 to 3% less time for 0.2% more bytes. Pieces of files are not cut any further.
- To try all 69 known packers of a stream side by side: 0.8% less time for 1.7% more work. While that phase lasts all threads are busy anyway.
- Only one of the two searches over the whole stream: 8 to 15% less time, but 0.3 to 0.8% larger. Samples from every fourth place: 15 to 19% and 0.6 to 1.2%. That would be the next thing to trade, but go and JavaScript are only 1% smaller than with 7-Zip as it is.
- To ask Windows for many pages with one call (`VirtualLock`): with 32 threads 48 µs for a page instead of 1.5, as all wait for the same lock.

**Single files are another matter.** Text of 5 to 50 MB in one file takes 1.3 to 3 times as long to pack as with zstd (webster 132 against 87 ms, samba 119 against 39, dickens 62 against 59), and nci, which repeats itself all the time, 227 against 33. The archives are a third to a half smaller. Up to 64 MB of text go the thorough way, because there are not enough blocks for all threads
otherwise, and the least it takes is one long sort. The goal of the level has never been measured there; it is a fifth of a second at most.

### The branch against 1.5.6 (29 December)

What people get who come from 1.5.6, all in one. Both programs built as for a release, in turns, on 8 cores of a Ryzen 9 5950X (16 threads), everything on a RAM disk, virus scanner off. The figures above compare with the state of this branch before each step, so they do not add up to these.

| | size | pack, ms | unpack, ms | memory to pack / unpack, MB |
|---|---:|---:|---:|---:|
| **`-1`** `silesia.tar` | -5.7% | 166 / 180 | 95 / 102 | 178 / 211, 263 / 236 |
| py | -2.6% | 172 / 184 | 347 / 345 | 234 / 245, 271 / 269 |
| `media.tar` | 0.0% | 71 / 77 | 58 / 59 | |
| **`-2`** `silesia.tar` | -5.9% | 368 / 356 | 241 / 241 | 365 / 328, 420 / 389 |
| py | -1.5% | 782 / 793 | 404 / 389 | 679 / 521, 367 / 358 |
| `py.tar` | -0.2% | 217 / 222 | 134 / 140 | 316 / 314, 240 / 167 |
| x64 | -1.5% | 158 / 162 | 115 / 115 | 261 / 225, 295 / 284 |
| `media.tar` | -0.1% | 78 / 78 | 91 / 74 | |
| packages | -0.1% | 566 / 607 | 307 / 311 | 759 / 722, 725 / 704 |
| headers | -1.5% | 315 / 297 | 392 / 336 | 288 / 206, 189 / 145 |
| documents, JSON, CSS | -2.2, -1.3, -1.5% | 209 / 191, 138 / 124, 113 / 106 | | |
| webster | 0.0% | 220 / 189 | | |
| **`-3`** `silesia.tar` | -7.8% | 1,694 / 1,497 | 416 / 418 | 1,179 / 861, 822 / 695 |
| py | -2.4% | 1,141 / 1,190 | 449 / 403 | 862 / 486, 521 / 488 |
| `py.tar` | -2.8% | 1,364 / 1,361 | 219 / 204 | 797 / 517, 623 / 514 |
| x64 | -0.6% | 687 / 612 | 162 / 137 | 657 / 341, 330 / 304 |
| packages | -1.4% | 8,334 / 8,833 | 2,464 / 2,453 | 2,832 / 1,596, 1,550 / 1,145 |
| go, `go.tar` | -3.0, -2.9% | | 1,041 / 945, 199 / 200 | |

1.5.6 / this branch, the best of 3 to 11 runs. A few percent of time are no difference here.

- **Of 36 sets** 16 get smaller at `-1`, 27 at `-2` and 25 at `-3`. One gets larger by more than 0.05%: `photos2` at `-2`, by 0.053% (20 KB). There a megabyte is nearly a tie between sorting and LZ, and LZ gets it since sorting has to be 3.9 instead of 3% ahead. On the sets for choosing, 3, 3.3 and 3.6% all make samba 0.53% larger and
  nothing else smaller, and 4.5% makes `packages` 0.04% larger, so 3.9 stays. Of 173 kinds of files the worst is `onenote` with +0.45% at `-2`, which falls on the other side of the limit from which on data counts as dense.
- **Against zstd** at its default, which `-2` must not fall behind for these two: packages 0.56 against 0.88 s to pack and 0.34 against 0.62 to unpack. `media.tar` takes 78 ms to pack against 71, and 74 against 47 to unpack; 1.5.6 is no quicker there. With 16 cores it was ahead.
- **Against 7-Zip** `-mx9`, to unpack at `-3`: `py.tar` 0.20 against 0.56 s, py 0.43 against 1.71, `go.tar` 0.17 against 0.64, with only 8 cores.
- **Ultra** needs about as much memory to pack as Maximum, and less to unpack. Best of 6 runs, seconds to pack / unpack and MB of memory, on the same 8 cores:

  | | `-3` | s | MB | `-4` | s | MB | 7-Zip `-mx9` | s |
  |---|---:|---:|---:|---:|---:|---:|---:|---:|
  | `py.tar` | 17,338,473 | 1.35 / 0.21 | 502 / 599 | 15,186,397 | 2.18 / 1.10 | 594 / 429 | 20,099,252 | 25.0 / 0.60 |
  | py | 17,127,451 | 1.18 / 0.38 | 477 / 514 | 14,988,261 | 1.84 / 1.16 | 564 / 335 | 20,021,623 | 21.1 / 1.73 |
  | `silesia.tar` | 39,048,090 | 1.20 / 0.32 | 842 / 713 | 36,145,843 | 2.84 / 1.79 | 895 / 577 | 48,690,074 | 53.2 / 1.39 |
  | x64 | 17,385,834 | 0.63 / 0.11 | 339 / 303 | 16,571,602 | 1.42 / 1.01 | 347 / 213 | 20,496,190 | 18.9 / 0.63 |
  | `go.tar` | 19,738,740 | 1.28 / 0.18 | 469 / 581 | 16,933,669 | 2.28 / 1.29 | 523 / 411 | | |
  | go | 19,267,905 | 1.28 / 1.06 | 490 / 473 | 16,613,959 | 2.07 / 1.72 | 509 / 291 | | |
  | media | 23,274,843 | 0.68 / 0.43 | 296 / 156 | 23,265,612 | 0.65 / 0.43 | 296 / 156 | | |
  | packages | 108,505,005 | 9.20 / 2.58 | 1,629 / 1,193 | 98,180,520 | 14.7 / 7.72 | 1,602 / 1,126 | | |

- **A large folder of compiled programs took longer** than with 1.5.6: `bigfolder`, 5.9 GB, +15, +10 and +35% at `-1`, `-2` and `-3`, and no other set showed it. That is over ([what it was](#why-large-folders-took-longer-29-december)). 1.5.7 / 1.6, middle of 5 in turns, on 12 cores and an SSD:

  | | size | pack, s | |
  |---|---:|---:|---:|
  | `-1` | 1,210,334,319 / 1,202,508,993 | 3.90 / 3.75 | -4% |
  | `-2` | 784,614,290 / 782,739,256 | 12.29 / 12.91 | +5% |
  | `-3` | 763,683,040 / 762,773,346 | 25.49 / 23.09 | -9% |

  One run each of the rest, on 8 cores: `-4` 734,331,982 bytes, 84.5 s to pack, 27.6 to unpack; 7-Zip `-mx9` with 8 threads 947,484,594, 313 and 11.9; zstd 1,569,695,415, 10.0 and 12.1.
  To pack it `-3` takes 2.1 GB of memory instead of 3.2, `-2` 1.3 instead of 1.8.

### Why large folders took longer (29 December)

Not the new methods, as everybody had thought: with all of them switched off, `-3` was as slow. A trace of every stage, for each kind of file in that folder by itself, showed where it went:

- **`-3`: the search for repeats that are far apart.** To save memory it had gone through its samples in eight passes of 64 MB instead of one. For 396 MB of debug symbols that was +39% of the processor time for the whole job, for as much of static libraries +35%. With samples of up to 512 MB it is +2% for both, and the archive is the same, byte for byte. How much it takes depends on the PC now: an eighth of the
  memory that is free, no more than a thirty-second of all that is there, and never less than 64 MB. Nothing else depends on that, so the same input still makes the same archive (`the_same_archive_with_little_memory`).
- **`-1`: the search for tables.** It took 4.0 of 54 s of processor time. Now it looks at 32 KB of a piece instead of 128, stops as soon as no layout can win any more, and in files with more than eight pieces asks every fourth one and the last two first; only neighbours of a table are asked afterwards. 1.4 s are left, and 0.07% of the size of that folder went for it.
  Photographs as cameras saw them got 0.7% larger at `-1` by that, and are 5% smaller than with 1.5.7.
- **`-1`: a filter that nobody needed.** Every piece without text got the tools to take machine code apart, a few hundred KB of fresh memory, before it was known whether there is any in it. Without that, `media.tar` packs in 88 instead of 94 ms and `packages` in 248 instead of 269.
- **`-2`: memory that is given back too soon.** All that is left there is time of the system, 27 instead of 18 s over 24 threads: since 27 December Furl gives back what nobody uses as soon as somebody asks for something larger, and gets as much anew a moment later. That is what saves a third of the memory. Open: to keep a part of it.

### Eleven more kinds of files (28 December)

A first look at what was added to the test data on that day from small public files (`bench/downloads.json`), nothing was tuned with it. One archive for each kind in `wide`, in KB; everything that Furl had made was unpacked and compared. The last column compares `-2` of this branch with 7-Zip.

| KB | before | `-2` of 1.5.6 | `-2` | `-3` | `-4` | 7-Zip `-mx9` | zstd | |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| camera-raw: pictures of cameras, RAW, 4 files | 14,856 | 10,996 | 10,797 | 9,862 | **9,806** | 11,410 | 12,463 | -5.4% |
| maps-osm: maps, OpenStreetMap, 2 | 1,527 | 635 | 632 | 602 | **524** | 685 | 722 | -7.6% |
| maps-shapes: maps, outlines of countries, 3 | 1,900 | 355 | 336 | 350 | **299** | 382 | 540 | -12.0% |
| elevation: heights, 2 | 1,279 | 253 | 253 | **249** | **249** | 539 | 681 | -53.2% |
| spreadsheets: tables for Excel, 5 | 742 | 215 | 215 | 190 | **126** | 329 | 366 | -34.6% |
| hdf5: measurements, HDF5, 2 | 2,105 | 1,016 | 1,007 | 1,007 | **1,004** | 1,020 | 1,020 | -1.2% |
| parquet: tables, Parquet, 2 | 1,988 | 1,554 | 1,432 | 1,265 | **1,197** | 1,321 | 1,568 | +8.4% |
| genomes: genomes, 4 | 1,655 | 376 | 373 | 367 | **314** | 364 | 436 | +2.3% |
| sequencing: readings of sequencers, 5 | 1,315 | 150 | 149 | 149 | **123** | 156 | 202 | -3.9% |
| mail: e-mail, 40 | 899 | 147 | 144 | 144 | **132** | 148 | 181 | -2.3% |
| server-logs: logs of servers, 4 | 1,598 | 105 | 103 | 103 | **73** | 112 | 153 | -7.6% |

`-2` is smaller than 7-Zip on nine of the eleven, and than 1.5.6 on ten. Heights and tables for Excel get half and a third smaller than with 7-Zip, as columns of numbers and as files that are opened. What does not go well, each file packed by itself as well:

- **Parquet:** it is one file, trips of taxis, with 1.5 MB. 7-Zip gets 1,261 KB out of it, `-2` 1,375 and `-3` 1,211. Its pages are not packed with Snappy. What `-3` does better there has not been looked at.
- **Genomes:** every file by itself is smaller than with 7-Zip, by 1 to 6%. Together they are 2% larger: they are about the same organism in four formats, and 7-Zip makes more of what they have in common (364 KB instead of 399 for the four of them, `-2` 373 instead of 388).
- **Outlines of countries:** by themselves the three files are as large at `-3` as at `-2` or smaller. Together `-2` gets 5% less than for each alone, and `-3` nothing.
- **HDF5:** half of it is the noise of a detector for gravitational waves, packed with DEFLATE to 97%, and nobody gets anything out of that. The rest is nearly all zeros.

### 80 more kinds of files (30 December)

Weights of language models, e-books, drawings with layers, databases, chips, buildings, measurements, packages, disks and more, two folders of each (`wide3` for choosing, `blind3` only measured as a whole). All 632 archives of 1.7.0 were unpacked and compared. Size against 7-Zip Ultra:

| | `wide3`, mean | larger | `blind3`, mean | larger |
|---|---:|---:|---:|---:|
| Fast | +8.6% | 60 of 80 | +8.9% | 56 of 78 |
| Balanced | −12.2% | 10 | −10.4% | 11 |
| Maximum | −14.1% | 8 | −11.2% | 12 |
| Ultra | −23.6% | 3 | −21.0% | 3 |

Fast is 6.5% and 7.8% smaller than zstd, but larger for 17 and 13 of the folders. All numbers are in [Benchmarks by file type](BENCHMARKS-KINDS.md).

**What the worst ones had in them**

- **PostgreSQL backups** (`pg_dump -Fc`) came out 7% larger at Balanced than the file itself, and 13% at Maximum. They cut a stream of DEFLATE into parts of 4 KB and put five bytes between them. Read as a part of the stream, these five bytes do not stop it: DEFLATE finds its way back after each of them. But the content has mistakes in it then, which keep it from
  getting small, and the notes take a quarter of what they stand for. Streams with long notes are looked at now: if a sample of the content
  says that opening does not pay off, and the stream breaks off or its checksum is wrong, it stays as it is, and so does the backup. In drawings of Autodesk Inventor there is a table of 512 bytes after every 64 KB. With so few mistakes the streams still get 30% smaller, and they stay open.
- **Redis:** the same random values are in files that go as text and in files that do not, and these two never see each other. In one stream the archive would be 0.5% larger than 7-Zip's instead of 12.5%.
- **Waveforms:** a counter in records of five bytes, which Furl took for a table of addresses in a program. Functions are not all of the same size, so what always grows by the same number is no such table any more.
- **Object files** came up on the way. Before a program is linked, nearly all of its calls lead nowhere, and the filter for programs makes a different number of each. Without the filter the object files of one large program get 3% smaller, but those that come with Go up to 12% larger at Fast, because it also puts other numbers in their places. So it stays.
- **Tables of numbers as text** (genetic variants, chip libraries): at Ultra 28 and 45% smaller than with 7-Zip, below that 1 to 5% larger.

**What people have most of**

- *Weights of language models.* BF16 gets down to 67.7%. If every byte is coded by its place in the number alone, the best possible is 67.0%, so nothing is left there. Of quantized weights hardly anything can be saved: Q8 shrinks to 96.5%, and 94.3% would be possible if the scale in front of 32 weights had a model of its own. The part of a Q4 file that was
  measured shrinks to 99%, and 95% would be possible in the same way.
- *E-books.* EPUB files are 32% smaller at Balanced and 43% at Maximum, because they are opened and their pictures packed anew. Kindle files hold text in a packer of their own that Furl does not open: only their pictures shrink, 13% in all at Maximum.
- *Drawings with layers.* Krita 46% and Paint.NET 59% smaller. GIMP packs its tiles in runs, Krita its own with LZF, and both stay as they are.
- *Sounds.* AIFF is 17% smaller. Headers of CAF, AU and W64 files were not read: the same 22 recordings took 9 to 19% more in these than as WAV files. Now they take the same. AU is also what Audacity up to version 2 keeps its projects in.

**For version 6 of the format**

- *Slices with any number of bytes between them.* The format has slices for PNG files, always with 12 bytes in between. PostgreSQL has 5. Compound files (Inventor, Revit, old Office documents) have a table of 512 bytes after every 64 KB, and SQLite 4 bytes where something takes several of its pages, such as the tiles of offline maps. A number for each stream would do. The
  backup that was measured has 49 MB of text in 7.5 MB, and the first 20 MB of it take 0.26 MB at Maximum.
- *Snappy, LZ4 and LZF.* They have few ways to do things, so what a packer did follows from the content, as with DEFLATE. Parquet, Apple's Pages and Numbers, LevelDB in browsers, Krita, Redis.
- *Runs of bytes* in GIMP, PSD and TIFF files, and the *LZW* of TIFF and PDF, which is that of GIF files with the bits the other way round.

### What comes next, and why (29 December)

The list on the [dream sheet](DREAM-SHEET.md#what-comes-next), with its reasons. "Trial" is a number from a lab program that only adds up what symbols would cost, or from settings that no release has. The published numbers of others were not repeated here.

**1. Programs at Balanced.** The largest group in the list of what 7-Zip does better: 60 folders with a single kind of files, VLC, the system of Ubuntu. A block of programs knows nothing of the others there, and is searched in the quickest way. Trial: all blocks of programs form one stream as at Maximum, and what the search over the whole stream finds is woven
into the quick search, or the normal search takes its place. Archives, and processor time with 4 threads:

| KB | as it is | quick, woven | normal search | `-3` | 7-Zip `-mx9` |
|---|---:|---:|---:|---:|---:|
| x64, 72 MB | 19,486 | 18,678 (1.2 times the time) | 17,555 (2.6) | 17,386 (3.4) | 20,496 |
| Audacity, 92 MB in 277 files | 18,718 | 16,929 | 16,018 | 15,723 | |
| so-riscv | 987 | 832 | 732 | 713 | 714 |
| dll-arm64 | 395 | 379 | 350 | 347 | 342 |
| locale-tables | 409 | 393 | 362 | 361 | 362 |
| ttf | 572 | 554 | 533 | 528 | 524 |
| sqlite-made | 639 | 632 | 598 | 585 | 591 |
| webassembly | 923 | 908 | 859 | 843 | 787 |

**2. Old Word files.** 463 KB with 7-Zip, 512 at Balanced and 574 at Maximum. A higher level that makes more of the same files has chosen wrongly somewhere.

**3. Source code in one TAR file, large texts.** Linux +13%, Python +10%, enwik8 +5% against 7-Zip. [What was tried](#what-was-still-missing-with-14) cost too much, but one thing came close: with matches from far away woven into the quick search, Go in a TAR file got smaller than with sorting, and Python did not. That needs a cheaper look at the
whole stream, which point 1 needs as well.

**4. Photographs at Balanced.** JPEG files were 35% of all bytes that Dropbox stored, and its program Lepton saves 23% of them ([paper](https://arxiv.org/abs/1704.06192)); Google's Brunsli names [22%](https://github.com/google/brunsli). 7-Zip and zstd get 2 to 3%, and so does Balanced. Maximum gets a fifth, in seven times the time that zstd needs. Trial with a single model for
each symbol (which groups of four numbers have something in them, how large each number is, the mean; contexts from the blocks to the left and above), in percent of the scans:

| | one model | two, averaged |
|---|---:|---:|
| 6 photographs of an iPhone, 23.8 MB | -14.7 | -15.5 |
| 28 wallpapers of `media`, 27.0 MB | -20.9 | -22.4 |
| 7 pictures of programs, 0.9 MB | -18.6 | -19.4 |

The time that is there: `photos2` takes zstd 104 ms to pack and 143 to unpack on 12 cores, and Balanced 71 and 79. If the rest is used up, each of 24 threads has to pack 49 MB in a second and unpack 25. Maximum manages 7 and 8, so the coder has to be about seven times as quick to pack and three times to unpack. That is not shown yet.

**5. Textures and prices.** Textures 13 to 25% smaller at Maximum and 8 to 17% at Ultra, tables in which one price follows from another one 13 to 19%. For comparison: the makers of Oodle name [5 to 15%](https://cbloomrants.blogspot.com/2020/06/oodle-texture-bc7prep-data-flow.html) for rearranging one kind of texture without losses.

**6. Files that are packed already.** Office documents, PDF, PNG, APK and JAR are most of what offices have. Maximum shows what is in there: packages 219 to 109 MB, `govdocs1-001` 246 to 207. Balanced has no time for more: it packs the Kodak pictures in 7.9 times the time of zstd as it is, `govdocs1-001` in 2.3.

**7. Pictures without losses.** The Kodak photographs come out 15% smaller than their PNG files at Maximum. Google found WebP [23% smaller than the best packer for PNG](https://developers.google.com/speed/webp/docs/webp_lossless_alpha_study), for pictures from the web. Several predictors and better contexts for the colours are what others have and Furl has not.
For video without compression most of a picture stands in the one before it.

**8. Numbers written as text.** Trial: every number goes to a column of its own, by the rest of its line and its place in there, and the archive of all columns is compared with that of the text. At Balanced: many-column CSV -19%, G-code of a 3D printer -24, SQL -10, share prices -8, a list of airports -3, cities as JSON -2, borders of countries +3, earthquakes +9, a 3D model +14, a log of
a web server +59%. Where the same line comes again nearly as it was, a column loses what belongs together. Papers on logs report the same limits: [12% for other packers when numbers go apart](https://arxiv.org/abs/2408.05760). ZPAQ makes `stanford-dragon` 29% smaller than 7-Zip does.

**9. More packed files, and Java classes.** CAB and MSI hold DEFLATE in parts of 32 KB; TIFF and PDF have LZW and fax pictures, for which there is only one way to write them; PSD files have runs of bytes; Parquet files come packed with Snappy [by default](https://arrow.apache.org/docs/python/parquet.html). Pack200, which takes Java classes apart, makes the classes of a
Java runtime half as large as xz alone: [5.1 instead of 10.6 MB](https://lists.debian.org/debian-java/2013/05/msg00007.html).

**10. MP3.** packMP3 saves [16% on average over 6,000 files](https://github.com/packjpg/packMP3). It is under the LGPL, so nothing of it can be used but the idea.

**Left out for now.** *H.264 and HEVC video* is the largest part of what many people have. A prototype by engineers of Dropbox saved [13% of videos from phones](https://science.slashdot.org/story/15/08/28/2014238/ten-dropbox-engineers-build-bsd-licensed-lossless-pied-piper-compression-algorithm), but only of the simplest kind, and it takes all of a video decoder.
For *AAC, FLAC and HEIC* no gain has been published that we have found. *Encrypted and random data*: only to notice it quickly.

## One level that is ahead of 7-Zip in size and of zstd in speed

Since 1.1.0 that is `-2`: for folders, and with 16 cores for large mixed files as well. On Silesia it needs 2.7 seconds of processor time to
pack and 2.0 to unpack where 1.0.0 needed 8 to 9 and 2.4, for archives that are 8.6% larger. zstd's default needs a good second, so with
eight cores it is quicker to pack such a file. What it took:

- One task per block from reading to payload (`direct_encoder.cpp`) instead of a chain of steps over all data. Every step finds
  its input in the cache, and there is no waiting between steps.
- Looking at an eighth of the data. All decisions come from samples of 8 KB. For 200 MB that takes 4 ms through a mapping, and 15 to
  20 with a call for each.
- The vectorised search of the quick codec in front of the adaptive LZ coder: 4 to 6% larger than with the normal search, in a
  third of the time.
- Text in blocks of 2 MB. All of Silesia with blocks of 1.5, 2, 3 and 4 MB: 48.56, 48.29, 48.02 and 47.80 MB.

Tried and left out:

- Coding runs by the rank of their byte (how many others came since) with short lengths in the same symbol: 3 and 6% larger on
  two texts.
- rANS encoding with reciprocals instead of a division: slower on Zen 3.
- Sorting and coding side by side on purpose, because one waits for the memory and the other for the processor. Alone in a loop
  that brings 15%, in the program nothing that can be measured.
- Trials on less than 128 KB: with 96 the wrong way is chosen for one of the twelve files of Silesia, which costs 0.5%.

- What waits for whom: with 31 threads and blocks of 1 MB, a file of 70 MB is little more than two rounds of work. The longest blocks
  have to come first, and the filter for machine code takes longer than all else that is done to a block (`Task::cost()`: 2.5%).
  Programs need no trial, so without text they begin while samples of the rest are tried (2.3%; with text it was 3% slower, because
  then the text should begin). A single LZ block of text that came last made all threads wait for 26 ms.
- Not to give photographs to the strong coder: it makes a literal of nearly every byte, takes four times as long as the quick codec
  and gains 0.3 to 1.5%. In a tar file they come in small stretches, for which that was not asked before (7% of the time for such a file).

Text is where this has its price. In source code, style sheets and the like, files repeat each other at a distance, and blocks of 2 MB
that know nothing of each other do not see that. Up to 32% more than with 7-Zip was the result for folders of a few megabytes. LZ with a
full search and distant matches, or blocks of 8 MB, bring it back, but need two to three times the processor time. In two cases that
hardly shows:
- For up to 64 MB of text: there are not enough blocks for all threads anyway.
- For small files, 48 KB on average or less, however many there are. A virus scanner looks at each one when it is opened, which takes
  0.2 ms and more. `tar | zstd` opens one after the other and needs a second for 100 MB of source code in 4,500 files; Furl reads them
  side by side and has most of that second left. This made the archive 7% smaller, and smaller than that of 7-Zip. What counts is the
  average of all files: the libraries in a folder of Python packages (835 MB in 21,739 files, half of them programs) are large files, and
  packed the direct way they made the archive 9% larger than that of 7-Zip instead of 5% smaller.

What is left is a single large file full of source code, such as a tar file: there 7-Zip stays ahead by 10%. By kind of file, in KB, text
sorted in blocks of 2 MB / 16 MB / LZ with a full search / 7-Zip -mx9: Python 5,228 / 5,013 / 5,002 / 5,014, C 2,119 / 1,981 / 2,127 /
2,141, headers 1,423 / 1,442 / 1,231 / 1,242, reStructuredText 2,198 / 2,027 / 2,241 / 2,310.

Tried for source code and left out:

- More words in the dictionary: 0.02%. A dictionary of its own for every kind of file is worth as much as it takes.
- To take repeats from 64 bytes on out of the group, so that blocks do not have to see each other: 0.3%. Each one takes about five
  bytes in the index and tears apart what surrounds it. Where LZ sees all the text, even those from 512 bytes on are better left to it:
  in a folder of style sheets the list of them took 2.4% of the archive. There it is 2 KB now.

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
- **A lighter search**, over 430 MB of such files. Tables for 2, 3, 4 and 6 bytes take 52 ns for a byte. Without the one for 2 bytes +0.45% and 50.6 ns, only 3 and 6 bytes +0.68% and 44.7, only 4 bytes +1.27% and 41.5; to pass over more
  positions (`PER_BYTE` 6 or 10 instead of 3) +0.1% and nothing gained. All of bigfolder2 with 3 and 6: 554.8 instead of 550.3 MB, 8.5 instead of 9.1 s. Not needed.
- **The quick search with matches from far away.** The search of the quick codec knows nothing outside of its block. Matches from the index of the whole stream, put between its own wherever that saves something, make text 5 to 8% smaller
  (py.tar 15.90 to 15.09, go.tar 15.93 to 14.67 MB, only the symbols) for 24 to 25 ns a byte instead of 18 to 21, which beats sorting in blocks of 2 MB for Go (15.06) but not for Python (14.86). bigfolder2 came to 622 MB in 6.3 s with it, bigfolder to
  882 MB in 11.5. As the full search was quick enough in the end, that was left out again. It is in commit d7d4a4e (`Weaver` in `codec/lz/parse.rs`). A full search only for blocks that keep more than 15% of their size: 564 MB, no time saved.

- **Folders full of packed files** lose by it: both sets of packages as one folder of 400 MB took 1.55 instead of 0.60 s for 321.0 instead of 325.7 MB, and tar with zstd needs 0.87. What hardly shrinks takes the full search three times as
  long. So a group of which 15% or more look random goes the direct way in such a folder, too: 325.3 MB in 0.78 s. In both build folders it is 4% at most, in the packages 31% at least.
- **Folders of a single group** lose as well, because there no group overlaps with another one: packages 0.77 instead of 0.50 s and no smaller, packages2 twice the time for 1.6% less.

**What is still open is `py.tar`**, a single file of 80 MB full of source code: 22.1 MB, 7-Zip 20.1, and there zstd needs only 0.14 to 0.19 s. Furl takes 0.16 to 0.18 s with 32 threads, 5 s of processor time or 60 ns a byte, and to sort and code a byte of
text takes 33 to 58 of them. What makes it smaller costs more: what is packed in it opened 20.3 MB in 0.40 s, the text the thorough way as well 19.1 MB in 0.57. The normal search with far matches makes 13.57 MB of the text instead of 14.86, for 76 to 89 ns. To reach the
goal there, something has to find what files share over 100 MB and spend less than 40 ns a byte for everything. Tried since:

- *The order of the members.* The folder itself packed the direct way makes 21.34 MB, but not because its files are in order of type: with the pieces of text sorted by the type of the member that they lie in, the TAR file gets 0.2% larger.
- *Repeats.* What makes the difference is 1 MB (py) and 7 MB (go) of repeats from 1 KB on, which samples do not show. The fingerprints that archives of several groups use find them in a single file as well: py.tar -1.4%, go.tar -2.7%,
  silesia.tar -0.3%, x64.tar -0.05%, media.tar -0.5%. But nothing else can begin before they are there, and that takes 15 ms for 100 MB: 9% of the time for py.tar, 11% for silesia.tar, 5% for x64.tar.
- *What is packed in there*, only streams with up to 4 (6) times as much content: 20.56 (20.27) MB. On top of 160 ms come 10 to search the file, 18 to copy it, 50 for the notes and 25 to look at everything once more. The names in the TAR file could spare the
  search, and mapped memory with room behind it the copy. Then 25 to 40 ms would be left. With fingerprints that would be about 20.2 MB in 0.2 s: the size of 7-Zip, but slower than zstd. So one side would be reached and the other one lost.
- *One round of blocks.* 91 MB of text are 51 blocks for 32 threads, and the second round looks half empty. But 32 blocks of 2.8 MB take as long (0.159 instead of 0.153 s), as do 64 smaller ones: with fewer blocks at a time each one is quicker, because
  threads do not share cores and cache any more. 0.1% smaller, go.tar 0.5%.

### A few megabytes at Balanced (29 December)

At Balanced, folders with a single kind of files were often larger than with 7-Zip Ultra, and most of them only hold a megabyte or two of programs, databases or fonts. Each block is packed by one thread there, with the quickest search. That saves time nobody would notice with so
little data. Now up to 8 MB go the thorough way, like folders of small files. Size against 7-Zip Ultra, chosen with 229 folders and confirmed with 217 others that were only looked at as a whole:

| | mean | larger | by more than 5% | mean, others | larger | by more than 5% |
|---|---:|---:|---:|---:|---:|---:|
| Balanced before | −5.2% | 75 | 38 | −5.2% | 70 | 34 |
| **up to 8 MB** | −8.2% | 42 | 5 | −7.7% | 46 | 6 |
| up to 16 MB | −8.4% | 41 | 5 | | | |
| Maximum before | −9.5% | 37 | 4 | −9.9% | 38 | 2 |
| **Maximum with smaller parts** | −9.9% | 36 | 3 | −10.1% | 35 | 2 |
| Ultra before | −21.0% | 6 | 2 | −21.0% | 5 | 0 |
| **Ultra with smaller parts** | −21.3% | 6 | 1 | −21.2% | 3 | 0 |

- **What gets larger.** Nine of the 229 folders grow by more than 0.3% at Balanced, by 1.7% at most. Of the others it is 16, by up to 6%. Packing both ways and keeping the smaller archive would prevent that, but only save another 0.03 to 0.14% on average, for another 0.02 seconds or more.
- **Time.** Usually 0.04 to 0.07 seconds more, with 4 threads as well as with 24, and about 0.1 for textures, photographs and FBX models. 16 MB would make raw video 29% and Linux programs of 14 MB 7 to 8% smaller, for 0.07 to 0.14 seconds with 4 threads. But camera RAW files would take
  0.24 seconds longer for 3.5%.
- **Smaller parts.** One sample decided for up to 4 MB of neighbouring data. That way PLY models would have come out 62% larger at Balanced, sound banks 7%. Now up to 16 MB of binary data in a group are divided into parts of 512 KB with a sample each, at Maximum and Ultra as well: PLY models are
  38% smaller there, sound banks and brain scans 17%. Neighbouring parts with the same answer are joined again before they are packed. When blocks ended at the parts instead, textures got 3% larger. For larger groups this only costs time (Silesia at Maximum: 0.2% larger, 12% slower).
- **More care for what is packed** (30 December). There are four things that Balanced leaves to Maximum when it opens files. With so little data, two of them pay. For the 44 of 309 kinds of files where anything changes:

  | | Size | Time to pack |
  |---|---:|---:|
  | **The lines of PNG pictures lose their filters** | −1.09% | +9.7 ms |
  | **All packers that are alike in the beginning have a go at the rest, not just six** | −0.61% | +2.3 ms |
  | A second attempt if none of these suits | nothing more | +1.1 ms |
  | Packers that cut up to a third of their matches short, not just a sixth | −0.02% | +4.9 ms |

  With the first two, NetCDF files get 19% smaller, icons 7.5%, PNG files 7%, old PowerPoint files 6%, MSIX packages 3.5%, and map tiles 1.5% larger. The last one took 94 ms more for Android packages and brought nothing there. To open everything as well, up to 32 MB of contents, would save another 0.5%, but unpacking takes 7 to 37 ms longer then, and is slower than with zstd for seven
  kinds of files where it is not now.
- **Better samples.** With so little data, Maximum and Ultra can try each part as a whole. That goes wrong for lists of random keys, where a quick search gives up early (42% larger), so data that looks random still gets a small sample. Balanced takes its 128 KB from four places instead of the middle, and looks closer if sorting comes near LZ: a database got 2% smaller. Samples of 64 KB are too small (Android programs +27%).
- **What did not help.** The quick search for 8 to 16 MB (text up to 36% larger). Counting on what the survey finds elsewhere when numbers compete with LZ (elevation data +42%, a brain scan +33%). A minimum gain before a part may leave its neighbours. A clearer lead before Ultra sorts anything (0.05% smaller on average, but a database 8% larger). And choices are close to perfect already:
  the best of every way for every folder would only save another 0.2% at Balanced and 0.1% at Maximum.

**What comes next here,** in this order:

1. *Up to 16 MB* once samples cost less, for raw video and larger programs.
2. *Programs at Balanced that see each other* (VLC 14% smaller for 2% more time in a trial, only where at least 15% stands elsewhere).
3. *Packed data that gains nothing from being opened:* a NetCDF file gets 4% larger than it was at Balanced.
4. *The better coder at Fast* for a few megabytes: 5.6% smaller, larger than zstd's archive for 15 instead of 29 of 229 folders, but about 0.01 seconds slower, which puts Fast behind zstd there.
5. *Steps for version 6:* calls in WebAssembly and RISC-V, records in Excel files up to 2003, rows of floating-point numbers.

### The quickest level and small files

`-1` was quicker than zstd everywhere, and smaller on 33 of 34 sets. 1,030 small SVG files came out 7% larger: blocks of a megabyte know nothing of each other, and zstd looks back 2 MB in the TAR file. As it takes longer to open small files than to pack them, there is time for
the coder of `-2` with the same quick search: 5 to 8% smaller for ten folders of small files, for 10 to 20% more time. Up to 8 MB of text there are fewer blocks than threads, so blocks of 3 MB cost little and let files see each other: SVG 1.54 MB (zstd 1.61), CSS and scripts another 4 to 7% less.
Sorted text would be 10 to 20% smaller than before, but takes twice the time, and SVG gets larger with it.

**Unpacking thousands of small files** takes as long as with tar on Windows, or longer: 11,476 files 9.2 s, tar 4.7. Nothing in Furl is slow there. A program of 60 lines that only writes these files takes 9.0 to 9.8 s, whether with 1, 2, 4 or 32 threads, for reading and writing or only for writing, with or without a date.
Closing is what takes the time, and not evenly: about every hundredth file waits for 40 to 100 ms, these are 1% of the files and 91% of the time. So the virus scanner lets a program that it does not know make 1,200 files a second in the long run, and 2,000 to 2,500 for the first thousand. Windows' own `tar.exe` it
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
  of 1,041 MB, but 0.3% more for source code. Not worth it.
- **How small the pieces are.** 512 bytes instead of 1 KB: 0.4% smaller, twice as much memory for fingerprints. Larger ones for archives of more than 8 GB,
  so that their memory stays the same.
- **Where to cut.** One in 64 places is chosen by eight bytes with a few vector instructions, and one in 16 of these by a hash of 48 bytes. To leave the
  hash out and look at sixteen bytes with vectors alone is a third quicker, which hardly shows in the whole, but makes twice as many copies and the
  archive 0.4% larger: data full of zeros has too few different places.
- **Fuller groups.** What is copied takes no memory for packing. To go on filling a group until 192 MB are left besides the copies: 802 to
  793 MB. Groups of 256 / 384 MB instead: 771 / 752 MB, but already the smaller ones of these take 1.1 GB more memory.
- **Copies in multiples of four bytes.** The coders make use of where in a number of two, four or eight bytes they are. A copy of odd length puts all that
  follows out of step: 22 of them made a folder of programs 0.5% larger. That goes for the next file as well, since small ones share a block. So a copy
  that ends with a file gives way at its front. Only what goes as a whole file stays as long as it is.
- **Pieces at multiples of sixteen bytes.** Extents were cut into equal parts at any byte. For sounds, which are full of numbers of two bytes, one byte more or
  less decided whether the next megabyte became 136 or 774 KB.
- **Shorter repeats at the quick levels.** Blocks of programs know nothing of each other there, and yet only repeats from 64 KB on were taken out. From 1 KB
  on it is 4% less, nothing changes for other data. From 512 bytes on another 1% less here, but 0.3% more for programs.
- **The list of copies** (250,000 of them) next to each other by kind, distances as differences: a third shorter than one copy after the other.
- **Reading.** Fingerprints take the bytes of a group before anything else can begin. To read all of a big file into fresh memory for that made `-1` 38%
  slower for 1.1 GB without repeats: 32 threads wait for each other when they all want new pages. In steps of 256 KB, which stay in the cache of a
  core, and once more for packing, it is 24% at `-1`, 9% at `-2` and nothing at `-3`. Files with repeats are packed sooner than before.
- **Repeats within a group** come from the same fingerprints. To sample all bytes for them in addition finds a little more (1% smaller), but takes 10% longer.
- **Comparing.** Equal fingerprints of 128 bits are equal contents, so only what lies around a repeat has to be compared. In a mapped file, where every
  page that is looked at has a price, this and the small steps save a fifth of the time in the system.

### The search for them takes less memory (27 December)

Samples of a whole stream lay in memory at once, five bytes for every position at `-3`. Now a long stream is gone through several times, each time for a part of all hashes, so that samples never take more than 128 MB; what is found is kept in five or six bytes per match instead of eight, by chunks of 128 KB, and
goes straight into the buffer of the parser. The same matches come out (`far_matches_in_passes`). A first version ordered blocks of 4 MB at a time and took 22% more memory than before, for the lists that needs.

## Files that are packed already

It began with the folder of a released program: 96.2 MB with Furl 1.3, 92.7 with 7-Zip at its strongest. It had a ZIP file with 1,118 files that all lay beside it as well, and a
program of 56 MB with the same files in it once more, and another program, packed. Now it is 39.9 MB at `-3` and 45.9 at `-2`.

- **To foretell what the packer did.** That streams of DEFLATE can be made again from their content and a few notes is known from *precomp* and *preflate*. In the ZIP file from above
  zlib's level 6 explains all but 215 of 13.3 million decisions, in the program all but 1,405 of 42.5 million. The notes for 55 MB of packed bytes take 19 KB.
- **Which packers there are.** Of 200 files of each kind, or as many as were there, the notes took this much of what was packed: JAR 0.2%, wheels, ZIP, PDF and GZIP less, pictures 7.6. With zlib alone
  it would be 3.7% for NuGet packages and 8.7 for Rust crates. The first ones come from Intel's version of zlib, which .NET had up to version 8: it looks at the next match before it settles for one,
  hashes with the CRC instruction, and drops matches of three bytes that are more than 12,000 away. The others come from zlib-ng and zlib-rs, whose highest level changes over to the hash chain of a later byte if that goes
  back farther. With both it is 0.1 and 0.02%. Packages of Windows are packed in parts of 64 KB that do not know each other: 11.5 to 0.7%. Checked with streams made by zlib 1.3, zlib-ng (Python 3.14)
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

**No waiting for the slowest packer** (27 December). First all packers were recognised, then all notes taken. One stream of py took 46 to 57 ms to find out about, the other 19 were done after 13, and 790 units waited. Now every stream goes on as soon as its own packer is known: 5% less time for py and go at `-2`, 3% for packages.
- **Streams that say nothing in the beginning** (29 December). One in 2,500 made-up streams stayed closed. A packer is recognised by the first 24,000 tokens at most. Where nothing comes again, all manners do the same, and the first one of them was taken; if the rest showed that it was another one, nobody chose again. Now all manners
  that suit the beginning have a go at the whole unit, but only if the notes would be too long otherwise, so it costs nothing where all is well. Such a stream of 400 KB with 46 bytes of notes had stayed as it was. What still stays closed in 180,000 streams are pieces that only the test makes, of single blocks: there nobody knows what the packer remembered,
  not even who knows the packer.

**Thousands of icons, and packers that nobody can foretell** (29 December). `notepad++.exe` has 8.5 MB and took Balanced 15 s of processor time, 1.8 µs for a byte, where 20 to 40 ns are usual. It has 2,029 PNG pictures inside, a kilobyte each. The largest one told which packer to expect, and that was another one than that of the icons, so for every icon all 69 manners
went through all of it: 1 to 13 ms, against 0.1 ms with the right one. Nearly every program of today has such icons, and VLC spent half of its time on that. What helped, for the same archives to within 0.003%:

- *A guide for every level that a packer names.* The two bytes before a stream of zlib say which of four levels it was. In a file with several streams the largest one of each is looked at first.
- *The likely manners first,* and whoever explains all of a small stream wins at once.
- *Matches that are cut short.* All packers that can be foretold take a match for as long as it goes. Zopfli, 7-Zip and programs that make pictures smaller cut 10 to 60% of them. To count that takes no search. Of 2,208 streams in ZIP, JAR, Office and PDF files, pictures and packages, 1,901 have fewer than 3% of such matches, and all but one of these are worth
  opening; above 25% it is one of 25. So Balanced gives up from a sixth on, Maximum from a third on.
- *Notes that get too long* are given up when they are, not at the end of a megabyte. And the middle of a stream tells as well as all of it which manner suits the rest.

| s of the processor to pack, before / now | `-2` | `-3` |
|---|---:|---:|
| Notepad++, 21 MB | 10.7 / 1.0 | 13.9 / 2.9 |
| Audacity, 92 MB | 7.2 / 1.8 | 12.4 / 8.6 |
| VLC, 189 MB | 5.9 / 4.0 | 15.5 / 14.9 |
| 173 kinds of files (time on the clock, 4 threads) | 13.2 / 8.5 | 21.4 / 16.9 |

### Little text goes all ways (28 December)

Which way text goes was decided by samples at all levels. What if somebody knew it in advance? All sets were packed three times: as Furl decided, with all text sorted, and with all text through LZ.

| | sets | wrong by more than 0.1% | mean | worst |
|---|---|---|---|---|
| `-2`, less than 1 MB | 112 | 29 | 0.60% | 6.2% |
| `-3`, less than 1 MB | 112 | 25 | 0.52% | 6.0% |
| `-2`, 8 MB and more | 26 | 1 | | |

So samples are good where there is much text, and wrong for every fourth small folder, though they see all of such a text. Three things that are right for much text are not for little: LZ is judged by the quick search times 0.9, it has a bonus of 7% because it finds more in all of the text than in a sample, or in prose a handicap of 7%.
Better numbers for these would help a little (that was tried before, for folders of a megabyte: four kinds smaller, four larger). But little text needs no judge:

- **Up to 2 MB of text go all ways at the same time, and the shortest counts.** That takes both ways together as long as the longer one, instead of a trial and one of them: in 31 runs in turns with 32 threads, folders of 60 to 80 KB take 13 to 17% less time to pack at `-2` and 13 to 20% less at `-3`; those of 0.5 to 2 MB
  7% less to 15% more at `-2` (at most 4 ms), and up to 34% less at `-3`. Of 68 kinds with 5 to 100 KB each 24 get smaller at `-2`, by 0.94% on average over all of them, 22 at `-3` (0.80%) and 6 at `-4` (0.17%, there is a third way); of 162 kinds with 0.3 to 2 MB each 14, 10 and 15. None gets larger.
- **One more way** (30 December). The first thing that happens to text is that frequent words get short codes. In tables of numbers that only cuts repeats short, so LZ also gets little text as it was: CSV files full of numbers get 8% smaller at Balanced and Maximum, dictionaries for spelling 4.5%, tables of SAS 2%. No kind gets larger, and if this way wins, the archive needs no list of words. It is only tried where the codes leave 80% of the text or more: of 142 texts this way wins for four, and three of them are like that. For wordy text it would only cost time (JSON 7%, CSS 15%).
- **How much is little?** 128 KB get 0.41% of the 0.47% that 4 MB get at `-2`; at `-4` the most comes between 512 KB and 2 MB (SVG 5.5%, source maps 4.0, Base64 4.0). Above 2 MB next to nothing is left.
- **A trap.** At Ultra a lane also leaves copies between its blocks in the group. When that way lost, they stayed, and bytes were missing. The assertion at the end of `encode_group` noticed, a test shows it now (`little_text_goes_all_ways`), and every way has a list of its own.

### Bytes that stand as letters (28 December)

After GIF the largest gap to CompressionAlgo was base64: 28%, and 18 to 26% for certificates, RTF, SVG and RESX, which have some of it. Six bits of every letter say something, and where they begin has nothing to do with the bytes, so no codec finds anything in there. A simulation came first (all such
runs taken out into files of their own): 45 of 329 sets have some, and get up to 48% smaller. So letters become bytes again from Balanced on, as contents of streams do, and what is packed in there is opened, too.

| | sets | `-2` | `-3` | `-4` |
|---|---|---|---|---|
| base64 and hexadecimal numbers (`wide/base64-hex`, `micro/base64-hex`) | tune | -26.6, -42.0% | -27.2, -42.7% | -28.4, -44.5% |
| old models and maps with pictures in them | tune | -38.0 | -38.0 | -45.2 |
| certificates | tune | -6.4 | -12.2 | -12.5 |
| RTF | tune | -9.1 | -9.8 | -11.9 |
| SVG drawings (`e-svg`) | check | -11.6 | -15.1 | -18.3 |
| PowerShell and C# (`e-cs-ps1`) | check | -9.2 | -9.3 | -17.9 |
| web pages (`e-html`), JavaScript, Go | check | -1.8, -0.9, -1.7 | -1.7, -1.0, -1.7 | -2.5, -2.9, -2.2 |
| a mailbox of 13 MB, made of files of the sets with Python's library for e-mails | | -19.3 | -32.6 | -37.0 |

7-Zip `-mx9` leaves 6.97 MB of that mailbox, Furl had 6.93 at `-3` before and has 4.67 now. No kind gets more than 0.02% larger.

- **Finding them.** 29 of 32 bytes are letters of base64: that is a run, or one of a few hundred odd places in a megabyte of text. From there on the lines tell: all as long as the second one, the same few bytes between them (also `\n` written out as in JSON, or quotes and spaces as in a list of strings). A megabyte takes 0.05 ms to
  search and 0.1 to 2 to look at, if it is full of lines like that.
- **What only looks like it.** Names of all letters in a font, one behind the other without spaces, passed every test for how many different letters there are, and got 1.2% larger. But bytes that come again are the same letters only if they begin at the same place in their group of four. In real base64 0 to 3.5% of all groups of four letters
  that came before stand at another distance (groups with fewer than three different letters do not count, as zeros come anywhere), in words without spaces 24 to 80%. The limit is 10.
- **Streams within streams, without a new list in the index.** The notes about letters have the notes about all streams in there inside, and the content has their contents behind the bytes. So versions, copies and readers did not have to change. The other way around, letters in something packed, would need a second list. They stay as they are.
- **First everything in one task for each run:** 10 to 26% more time to pack three sets, as one run with a large picture took 62 ms while everybody waited. Now what is packed in letters is looked for together with all other streams, as if texts were files, so packers are found out side by side, and Balanced spends no more on it than on others. Web pages still take
  30 ms longer, as much as if their pictures were files of their own.
- **What is known stays as it is.** An older version can have a mailbox as letters. A new e-mail of 10 KB then took 330: everything was opened, and stored once more. Now a stream or a run of which seven eighths are known stays closed, whatever it is. And letters that also stand in the contents of something packed (a page beside a ZIP file with that page) stay
  letters, so that one is a copy of the other. What is left: a page comes first, and a later version brings an archive with that page. Then its letters are stored as letters, too.

**Letters that look like a number** (29 December). An attachment that begins with zeros begins with "AAAA" in base64, and that can be a hexadecimal number as well. Furl took it for one, gave it up, and went on behind it, in the middle of a group of four letters: all bytes from there on were shifted by a few bits. They came out right, but nobody recognised the same
file beside it, or found anything in what was packed in there. One of 200 mails with other contents showed it, 285 KB instead of 134. Now such a number is base64 if other letters follow right behind it or in the next line. What turns out to be no base64 is looked at once: a look at the rest of the line behind each number made 16 MB of numbers in one line take 14.7 instead of 0.1 s. A look at a few KB is not enough, the beginning of a program can be too monotonous to tell. What remains: bytes that make nothing but digits (`D3 4D 34`), in lines of which the first one does not end with a whole group.

### Pictures in GIF files (28 December)

The largest gap to CompressionAlgo in one kind of file was GIF: 41%. Their dots are packed with LZW, where both sides fill a table with strings in the same way. Whoever packs could choose, but hardly anybody does: of 632 pictures in 40 files, 629 come out bit for bit from a plain packer that takes the longest known string
every time and begins a new table at one of three sizes. With the places of new tables written down where they are odd it is 631. So a picture needs notes of six bytes, no search for its packer, and no patience.

| 40 files, 1,098,916 bytes | before | now | |
|---|---:|---:|---:|
| `-2` | 1,016,230 | 778,417 | -23% |
| `-3` | 1,016,236 | 699,751 | -31% |
| `-4` | 1,016,230 | 629,398 | -38% |

- **They are in more places than one thinks.** The source code of Samba in the Silesia collection has some in its documentation: 9% smaller at `-2` and `-3`, 12 at `-4`, and `silesia.tar` 0.9% at `-3`.
- **What it costs.** 24.7 million dots come out of a megabyte of moving pictures. A thread reads and writes 270 to 290 MB of dots in a second. `-2` believes the size in the header and keeps to its limits (16 MB of content and an eighth of all files, 64 bytes of content for a packed one), so a large picture with little in it stays closed there.
- **Headers in headers.** One header brings all pictures of its file, and others inside of what somebody has looked at already do not count. Otherwise a file made of nothing but headers, each of which leads to its end, takes a second for 2 MB and hours for 100.
- **One table for a string and its next dot** is searched by hash. Whoever chooses the dots can make all of them collide, so there is a limit to that, for both sides.
- **A picture without a code for its end** can seem to have more dots than it has, from the bits that are left over. They come back all the same.

**Ultra is easily disturbed.** `py` took 16 KB more at `-4` afterwards, although its pictures have 4.7 KB in all. Any small file beside it does the same: -5 to +60 KB for some thousand bytes of anything, 0.4%. It is where the blocks of mixed text end that moves. So differences of that size in a single set mean nothing.

### Line filters of PNG pictures

PNG takes from every byte what its neighbours suggest, with one of five filters for each line. That helps DEFLATE and hides from Furl's models what the picture looks like. So `-3` undoes the filters when it has
opened a stream (the filters of all lines first, then the dots), and applies them again before the stream is made again. The dots are samples of a known shape. Two halves of the pictures that programs bring
along, 840 to choose with and 1,413 to check, and sets with pictures in them:

| `-3` | to choose | to check | `py` | `go` | `go.tar` |
|---|---:|---:|---:|---:|---:|
| with their filters, MB | 30.75 | 33.72 | 17.544 | 19.864 | 20.328 |
| all undone | -8.7% | -6.1% | -0.88% | +0.19% | +0.19% |
| what a trial of each picture says | -8.6% | -6.2% | -0.91% | +0.25% | |
| a trial of neighbours together, up to 1 MB | -8.4% | -6.3% | -0.96% | 0 | +0.10% |
| the same, but only if that is 3% better | -8.1% | -6.2% | -0.94% | 0 | 0 |

`py.tar` gets 1.5% smaller, `mozilla` 0.05%, and nothing larger. Packing takes 3% longer if there is nothing but PNG pictures, and as long as before otherwise; unpacking is no slower.

- **Variants of a picture** made `go` larger: its test pictures are the same few in other formats, sizes and brightnesses. A filter leaves differences, and these stay the same when a picture gets brighter; the dots do not.
  A third of all strings of 7 bytes in one of them is in others as well, and 6% when both are undone. So all pictures that lie together have to go the same way. For each of them alone the answer is wrong even with the thorough
  search, and `go` gets larger than with all of them undone. What has something in common can also be farther away, which no trial sees: that is what the 3% are for.
- **How much to try:** all of a party or half of it gives the same archives, a quarter (256 KB) 0.2% larger ones for half the time. With the quick search in place of the usual one the gain is 6.7 and 5.3%.
- **Only once.** When a group gets too full, the packer looks into its streams before it opens them. To undo lines there, too, took 17% more time for a folder of pictures and gave nothing.
- **Rules that a good trial has made unnecessary:** to leave lines alone that all have the filter "sub", LZ blocks for pictures alone, and limits for the size of a picture.
- **At `-2`** it would give 0.4 and 0.3%. Not worth it there.
- **What it does not do:** a folder of nothing but PNG files (38 MB) takes `-3` 9 s, and 7-Zip 4.4 (39.2 MB instead of 31.6). Finding out how each of them was packed takes most of that.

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
- **Packed files** are opened if they are the best of all that a group has. When a snapshot looked at 64 MB at a time instead of the whole group, it was 3% larger.
- **Pieces that lie apart.** Up to 1.7, only pieces that were new from the first byte to the last had a fingerprint. All others, which have something in them that was in the archive already, were read from there and compared for every new version, however little had changed. That was 30% of
  a large file with mixed contents (2.4 GB, 717 MB with `-2`). Now they are on a list of their own, which earlier versions of Furl do not see, and every part is copied from where it really is:

  | another version of | before | now |
  |---|---:|---:|
  | that file, with nothing but another date | 13.7 s, 1,690 MB read from the archive | 1.5 s, 389 MB |
  | 3,000 blocks of 4 KB changed in it | 16.8 s, 1,960 MB, 12.7 MB added | 11.0 s, 1,365 MB, 12.9 MB added |
  | another date, after four versions have gone | 12.7 s, 1,660 MB | 1.5 s, 389 MB |
  | the disk of a Windows 11 (16.4 GB, 6.1 GB with `-2`), unchanged | 118 s, 1.8 GB | 27 s, nothing |

  The 389 MB are what it takes to read back 2 GB of the new version, which larger ones like that disk go without.
  - What repeats itself for more than a megabyte has no place to cut, so nobody had a fingerprint of that either: 81 MB of the first file.
  - Groups ended at any megabyte of a large file, so the pieces there were others in the next version, whose groups are larger because nearly all is known. That was 75 MB read for nothing. Now they end at multiples of 4 MB.
  - Several pieces that lie apart can have the same place in the archive. Old contents were left out as soon as their place was known, and with that ten small changes took 85 KB instead of 7. Now it counts how often the old file has a place, and how often the new one.
  - Of more than 10,000 such pieces two had more than 255 parts, so 512 is the limit.
  - What does not get better: 3,000 changes all over a file still take most of the archive, because LZ needs what comes before a block. So does 1% of 976 documents, with 180 to 230 of 243 MB as before. Half of that is for reading back, the other half for 3 to 22 MB of old contents.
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

### Files out of an image in an archive (31 December)

`furl l backup.furl/C.vhdx` reads an image where it lies in the archive (`archive/inside.rs`). For the list of a complete Windows 11 (16.5 GB, 152,929 files) that means 129 places in the image, 318 MB together.

| | Balanced | Maximum |
|---|---:|---:|
| archive | 6.12 GB | 5.63 GB |
| time for the list, against the same image as a file on the disk | 3 times | 30 times |

- **At Maximum each place takes 0.1 to 1 second.** Blocks go on where others have ended, so everything in front of a place has to be unpacked first, and the strongest methods for programs only unpack some 20 MB/s with each thread.
- **Larger parts don't help.** With 4, 8, 16 or 32 MB at a time instead of 1 MB, fewer places are read (down to 46), but each takes longer. The list came 5% sooner with 4 MB, and 3%, 18% and 26% later with the others.
- **Nor do whole groups**, unpacked once and then kept in memory, although the places lie in only 20 groups: 41% later.
- So an archive with images from which people want single files belongs to Balanced. Maximum only makes this one 8% smaller.

### A disk that a PC starts from (27 December)

An image of `C:` alone does not start: the programs that begin, and the list of what can be started, lie in other partitions. So `furl m system.furl C: --disk` takes all of the disk. What was decided, and why:

- **All volumes at the same moment.** Windows makes shadow copies of several volumes as one set. It cannot do that for FAT, which the partition for EFI has, so that is read as it is, like everything else that is no copy. As that can change while it is read, such an image is read once, not looked at
  where it lies. A test has contents that change with every look, and a file with other contents where they are said to come from: before, Furl would have taken that file.
- **Partitions for repairs** are small and often nearly full, and then Windows has no room for a copy (50 MB, or 320 from half a gigabyte on). If the set fails for that reason, only those volumes are copied that people see. Nobody writes to the others.
- **What belongs to no partition** can be most of a disk, and nobody knows what is in it without reading it. 16 MB are taken at either end of a gap: programs that start a PC lie in front of the first partition, tables at the very end.
- **Nothing is changed.** The numbers of the disk and its partitions are what the list of systems names, so they stay. That also means that Windows must not see the original and the copy at the same time, or it gives one of them new numbers.
- **The name** is "Disk with C.vhdx". Windows counts its disks anew when one is added, and under another name the next version would be another file.
- **The registry is written down first.** No program is asked to write what it has in memory, and Windows keeps what is new in the registry there for up to a minute. In images of a Windows 11, a value was missing that was 40 s old, another one that was 20 s old, and the restored PC had new files with an older registry. `RegFlushKey` takes 4 to 17 ms for one of its parts, and then a value that was written right before is in the image.
- **To put it back** is to extract it: a virtual PC starts from the file. Nothing here writes to a drive.

**It works** (28 December). `tools/boot-test.ps1` puts Windows PE on a virtual disk of 9 GB with four partitions, starts a virtual PC from it, and has `furl m ... --disk` make two versions while the disk is in use, somebody writes to it and a file is locked. Then the original goes, both versions are extracted,
compared file by file on every partition, and a virtual PC starts from each. That for EFI and for BIOS, 21 minutes in all:

| | EFI | BIOS |
|---|---:|---:|
| in the image: used of 9 GB, archive with one version | 2.58 GB, 720 MB | 2.58 GB, 722 MB |
| what the second version adds | 4.5 MB | 4.2 MB |
| files that are the same in both versions, the locked one among them | 24,231 | 24,142 |
| a PC starts from version 1, and from version 2 | yes, in 13 s | yes, in 13 s |

- One file on each disk could not even be read on the original by the script, and was compared by size and date.
- It took nine runs until the script itself was right. `bcdboot` refuses to make a list of systems for another disk on a PC that is running, so the script makes one with `bcdedit`; and the system has to be found by a file (`locate`), as a partition named in that list is one of this PC. Furl was right in all nine.
- **What the test does not show:** a real disk, one of hundreds of gigabytes, Windows itself instead of Windows PE, BitLocker. Every version still reads all of the disk that is in use: 9 s for these 2.6 GB.

### A disk that comes back smaller (31 December)

`furl restore` brings back the disk in an image, also onto a smaller drive. The largest volume with NTFS then gets smaller. Windows can do that too (`Resize-Partition`), but only with a volume that is on a drive already. Furl has to do it while it reads the image, because the large volume has no room on the small drive.

**Files slide to the front and keep their order.** From some cluster on, everything in use moves forward until nothing free is left in between. The obvious way would be another one: take what lies behind the new end and put it into free places. But on a nearly full drive, these are small and many. A large file would be cut into thousands of pieces, its
record would have no room to list them, and Furl would have to make new records. Sliding cuts nothing, and what a record says about its places never gets longer. It moves more than necessary, but all of the drive is written anyway.

**What Windows does when it resizes a volume** was the model for the rest. We let it make one smaller (4 KB clusters, 3 GB to 1.8 GB) and others larger (also with clusters of 512 bytes and 64 KB):

- The map of clusters in use gets shorter, in whole pieces of 8 bytes. Bits behind the last cluster are 1. For a larger volume, the map gets one more piece of the disk.
- The list of bad clusters is always as large as the volume. The first sector has the new size, and its copy moves to the new end.
- Dates, sizes in folders, and the log stay as they are.
- With 64 KB clusters, the copy of the first four records has room for 64. Windows only keeps the first four up to date. 40 of the others were old, even on a new volume.

#### The log of a drive

Before NTFS changes anything about its files, it writes into its log (`$LogFile`) what it will do and in which clusters. After a power failure it does the last changes once more. If the clusters have moved in the meantime, it writes over whatever is there now. In a volume on which five programs were working, 17,189 entries stood in the log, and eight seconds after
the last program had stopped, 375 pages still had to be written.

**A shadow copy has nothing waiting.** Microsoft's description of `IOCTL_VOLSNAP_FLUSH_AND_HOLD_WRITES` asks file systems for a "consistent and up-to-date state" that is "read-only mountable". NTFS then writes that the log is finished: both pages at its beginning say "clean" and version 1.1 (an open volume has 2.0), the last entry is a checkpoint with four empty
lists, and nothing comes after it. A volume that was closed properly looks the same.

| Shadow copies | Log finished | Each cluster has one owner, and the map agrees |
|---|---:|---:|
| LTSC 2019, with five programs at work | 8 of 8 | 8 of 8 |
| Windows 11, with five programs at work | 108 of 108 | 108 of 108 |
| `C:` of both, with two programs at work | 2 of 2 | 2 of 2 |

So Furl only gives a volume another size if its log is finished. Otherwise it says why not (`image/journal.rs`). Whether the image comes from a shadow copy doesn't matter for that. If a drive was read while others wrote to it, either its log isn't finished, or something changed between reading the log and reading the files, and the clusters no longer fit together. If all of it
does fit, Windows plays nothing back, at the old size or at the new one. Images also say which drives were in use while they were read, and `restore` tells people.

**The log stays as it is.** Other programs empty it when they resize a volume. Windows numbers the entries and writes the number of the last one into every record. In an emptied log the numbers start again at 0x604415, while the records here had up to 0x6a1acb9. We expected that to lose changes in the next power failure. It didn't: after six simulated ones on Windows 11, `chkdsk` found
nothing wrong with the emptied log, nor with the one that was kept. So a volume that another program has treated like that is restored like any other.

#### What else knows places on a volume

| | |
|---|---|
| `$MFTMirr`, a copy of the first records | made anew from the new records |
| First sector, and its copy at the end | made anew: the size, and where the table of files and its copy are |
| `$Bitmap` | made anew |
| `$BadClus` | empty afterwards. Bad clusters are places on the old drive, and nothing was in them |
| Lists of attributes | name records, not clusters. They stay |
| `$Extend\$RmMetadata\$TxfLog`, the logs of transactions | name files by their numbers. Windows lets other programs move `$Tops` and `TxfLog.blf` while it runs. On volumes that Furl has made smaller, transactions work, those that are kept and those that are taken back |
| `$Repair` (`$Corrupt`, `$Verify`) | what `chkdsk` still has to repair. A volume with errors about clusters keeps its size anyway |
| `$Bitmap:$SRAT`, the storage reserve of Windows 11 | says how much is reserved, not where. But see "Room that Windows sets aside" |
| Restore points | see below |
| List of systems to start (BCD) | finds disk and partition by their numbers with GPT, and by the first byte of the partition with MBR. So nothing in front of the volume that gives the room moves. With MBR, Furl refuses if another Windows would have to, also one in an extended partition. If BitLocker has locked a partition, nobody can see whether there is a Windows on it, so it doesn't move either |
| First sector of the marked partition of an MBR disk | has been told where its partition begins. It may not move either |
| Drive letters | go by the number of the partition with GPT. With MBR they go by its first byte, so `furl restore` says that they may change for partitions that had to move. We know that from how Windows stores them, and haven't tried it |

**The recovery system on MBR disks.** Its partition usually lies behind `C:`, so it moves. With GPT, it still starts afterwards. With MBR, Windows looks for it at the old place and switches it off. `furl restore` says so, with the two `reagentc` commands that switch it on again.

**Restore points.** Windows keeps older shadow copies in files, and a list behind the first sector says at which bytes of the volume these are. It would go on writing there. In the smaller volume the list is gone, as on a volume that never had any.

In images restored at full size, the list is still there, but the files it points to are garbage: a shadow copy doesn't preserve earlier ones. Could Windows damage files with that? LTSC 2019 and Windows 11 both notice ("The shadow copies of volume … were aborted during detection", volsnap 29) and drop them. We then let four programs write to such volumes for a minute, as much as they could.
Of 99,752 and 191,061 files and folders, 13 and 45 were different afterwards, and only in how much room Windows keeps ready for them. All contents were the same, and a new restore point could be made. So there's no danger. But the old files stay, about 1 GB here, and nobody deletes them.

#### Room that Windows sets aside

Windows 11 keeps room for its updates and counts it as used for everybody else ("storage reserve"). Our first version didn't know that. It made a volume of 20 GB with 404 MB left, and Windows said "0 MB free". `chkdsk` found nothing, and all files were right. Only the event log gave it away: transactions couldn't start (Ntfs 137 with the error 0xC000007F, disk full),
and there was no room for a new shadow copy. It was the same with 24 GB, and everything was fine at full size. A PC like that would hardly have been usable.

So what is left of that room counts as needed now. It stands in `$Bitmap:$SRAT`: a list with 12 bytes for each kind (number, flags, clusters set aside), and a list of how many of them are in use. Microsoft doesn't describe it, but `fsutil storagereserve query` on a running Windows 11 gives the same numbers for all three kinds. If the lists look different some day,
Furl doesn't make the volume smaller and says why.

**How much has to stay free besides.** LTSC 2019 looked at volumes of 12 to 650 MB, with clusters of 512, 4096 and 65536 bytes:

| Left free by Furl | Transactions | A new shadow copy |
|---|---|---|
| up to 4.5 MB | don't start | too little room |
| 6 to 30 MB | work | too little room |
| 46 MB and more | work | works |

Furl needs shadow copies for the next backup. So 1/16 of what is used stays free, at least 48 MB and at most 1 GB. With that, Windows 11 has nothing to complain about either, at the smallest size of all these volumes.

#### What came out

**Whole volumes, compared byte by byte.** Both images are of a Windows that was running, with restore points and two programs at work on `C:`. These were made before Furl left more room free, so they are even tighter than what it allows today:

| A disk of 68.7 GB | LTSC 2019 | Windows 11 |
|---|---:|---:|
| restored to | 11.6 GB | 20 GB |
| smallest size today | 11.9 GB | 26.8 GB |
| records, and places that had to move | 75,916 and 1,487 | 151,204 and 1,275 |
| files and folders that another Windows sees | 101,890 | 192,929 |
| of these, different from those at full size (contents, streams, rights, dates) | 0 | 0 |
| `chkdsk` | no problems | no problems |

Only what Windows itself writes into "System Volume Information" when it mounts a drive isn't counted.

**Checked first.** Before anything on a drive is deleted, `furl restore` reads everything that it's going to write, through the same plan. So a damaged backup doesn't cost anybody the old contents of the drive. From one SSD to itself, with 16 threads:

| | LTSC 2019, to 25.8 GB | Windows 11, to 34.4 GB |
|---|---:|---:|
| read and written | 10.1 GB | 18.4 GB |
| check | 19 s | 34 s |
| writing, and comparing | 25 and 3.5 s | not measured |

The check takes 40% of the whole time. `--skip-check` leaves it out, for somebody who has just tested the archive.

**Whole PCs.** In a virtual PC, a running Windows makes an image of its own disk (68.7 GB) while three programs work on it, and restores it to a second, smaller drive. Then a new PC starts from that drive (`tools/restore-test.ps1`).

| LTSC 2019 | EFI, to 25.8 GB | EFI, to 14 GB | BIOS, to 25.8 GB |
|---|---|---|---|
| the new PC starts, and `chkdsk` finds nothing | yes | yes | yes |
| files that are what they were | 81,732 | 81,729 | 81,732 |
| files with the same date, but other contents | 3, not looked at | 1, as it is in the image | 3, as they are in the image |
| a new restore point can be made | yes | yes | yes |
| after a power failure during work, `chkdsk` finds nothing | yes | yes | yes |
| the recovery system starts | yes | yes | no, see below |

Files with the same date but other contents are ones like `edb.log`, which Windows writes into without giving them a new date. They came back as they are in the image, and Windows changed them afterwards.

With a BIOS, Windows had switched its recovery system off, as expected. The two commands switched it on again, and Windows listed it at its new place. But after the power failure it was off again, so the PC started as usual. That has nothing to do with Furl: on a PC that had never seen it, a power failure 30 seconds after `reagentc /enable` also threw the change away, and after 180 seconds it stayed. So the test now restarts Windows once before the power fails.

Windows 11 hasn't been through all of this yet. Its volume was only compared and checked as described above. Windows 11 on a PC with a BIOS hasn't been tried at all; Microsoft doesn't support that.

### A USB stick that restores a PC (1 January)

Furl Backup makes a stick that starts a PC which has lost its drive. It's made of the recovery environment of the PC on which somebody makes it, so nothing of Microsoft's has to be passed on. What we learned about that environment, in Windows 10 LTSC 2019 and Windows 11:

| Question | Answer |
|---|---|
| Which boot files does the stick need? | The whole folder `EFI\Microsoft\Boot` of the PC's own EFI partition, without the BCD files. With `bootmgfw.efi` alone it ends with 0xc000000f. As these are the files that the PC starts with every day, Secure Boot accepts them |
| What does Furl's window lack there? | `dcomp.dll`, which normally brings it onto the screen, and Segoe UI. So there's a second way without DirectComposition, and the fonts come from the PC |
| Does networking work? | Shared folders with a name and a password, TLS and the key store all do. `wpeinit` starts the network and waits 90 seconds if nobody gives out addresses, so the window doesn't wait for it |
| Can it unlock BitLocker? | Everything is there for it. `manage-bde` only takes a password from the keyboard, so Furl asks WMI, and the password is in no command line |
| What time is it there? | That of Seattle, whatever the PC says. People choose a version by its date, so the stick takes the time zone of the PC along |
| Which letter does the stick get? | Often `C:`, so nothing may take `C:` for the Windows of that PC |

**What went wrong on the way:**

- The ISO file didn't start with EFI, and the PC only said "The boot loader failed". Microsoft's small program at the beginning of a disc looks for `bootmgr.efi` in the top folder, which a stick doesn't need. Of two ISO files that only differed in this file, the one with it started and the other didn't.
- Windows' own way to write a disc (IMAPI) marks the image for EFI as a floppy disk, because it has exactly that size. "No emulation" only counts if it's set after the image has been handed over. Windows' own discs don't have that mark, so Furl's don't either. But that wasn't the mistake: a virtual PC with EFI starts from the same ISO file with and without it. A real PC may be stricter.
- Microsoft's image for discs comes in two kinds. The usual one waits five seconds for a key and then fails, so the ISO file uses `efisys_noprompt.bin`.
- A USB drive in a storage pool has no volumes that Windows would show. For a list that only looks at volumes, it's empty. So making a stick asks the same function as a restore which drives have to stay as they are.

**Why the window isn't drawn with a swap chain there**

The window on the stick ended by itself after about five minutes, and the PC restarted in the middle of a restore. At first it looked like too little memory, or like a PC on which nobody presses a key, but a log on the stick showed 2 of 4 GB in use and keys every 40 seconds. Windows' own error report had the answer: `dxgi.dll` of Windows 11 (10.0.26100.1) had damaged its own stack (error c0000409). Nothing in our calls goes against the documentation.

| How the picture got into the window, in the recovery environment of Windows 11 | A picture every 20 ms | A picture every 250 ms, as during a restore |
|---|---:|---:|
| Swap chain for the window | ended after 35 s and about 1,000 pictures | ended after 265 s and about 1,000 pictures |
| Drawn in memory, copied with GDI | 600 s and 18,900 pictures, still fine | 1,020 s and 3,900 pictures, still fine |
| Processor time with GDI | 10% of one core | 1.8% of one core (swap chain: 1.7%) |

So it's the number of pictures that counts, not the time. GDI costs next to nothing more, also if it always copies the whole window.

### Later images only read what may have changed (1 January)

**Why a second image took so long.** Furl read all of the drive again and took a fingerprint of every piece. The threads spent most of that time waiting for the disk. Now it takes over every megabyte that is certainly the same. The disk of a Windows 11 in a file (51.5 GB, 16.5 GB in the image, nothing changed, 16 threads, one run each):

| Image | Time | Not read |
|---|---:|---:|
| first | 24.0 s | |
| second, before | 14.0 s | nothing |
| second, now | 3.7 s | 13.2 of 15.4 GB |
| second, everything read and compared | 13.8 s | nothing, no difference in 13.5 GB |

The archive got 0.2 MB larger. What is still read is mostly the storage of shadow copies, other files of the system, and partitions without NTFS. About half of the 3.7 s goes into checking up to 2 GB of older blocks in the archive.

**What helped, one after the other:**

| Step | Taken over | Time |
|---|---:|---:|
| only megabytes with nothing but certain files in them | 3.1 GB | 18.0 s |
| a clock that was set back long ago does no harm any more, and folders and the like inside of a megabyte are read and compared if they are no more than a quarter of it | 13.2 GB | 10.4 s |
| large pieces of images end at every megabyte, so what is read is found without unpacking its neighbours | 13.2 GB | 3.7 s |

**What it takes if something has changed** (1 January). In a virtual PC with Windows 11, the second image of C: took 54 s, although only 5.5 of 19 GB were read. Half of that went into unpacking older contents, one group after the other, and another 13 s into checking older blocks before anything else began. The same disk in a file as above shows it as well: here some megabytes count as changed, each in three places of 4 KB (four threads, lowest priority, the disk read past the cache of Windows, middle of two or three runs; in another one the disk was busy with something else, and it took 60 s):

| | 1,232 MB with changes, 3.7 GB read | 69 MB with changes, 2.6 GB read |
|---|---:|---:|
| before | 38.2 s | 18.5 s |
| now | 24.5 s | 9.0 s |
| of that: looking for changes | 3.9 s | 1.9 s |
| reading | 4.0 s | 2.8 s |
| comparing | 1.9 s | 2.2 s |
| unpacking older contents | 13.6 s | 1.4 s |
| added to the archive | 15.7 MB | 2.0 MB |

The first image of this disk takes 73 s. If nothing at all has changed, skipping 15.5 GB takes less than a second beside the check of older blocks.

- **Several old groups at once.** 786 steps of unpacking took only two or three of four threads, as the blocks of a group often wait for each other.
- **Older blocks are checked beside the work**, by threads of their own that know in front which ones the first groups need.
- **Every megabyte is compared with the one that was in its place on the disk**, and with nothing else. Before, it was what was around the same place in the file, and that is another place as soon as a few megabytes more of the disk are in use. That leaves out 160 of 786 steps with many changes, 175 of 302 with few, and the archive doesn't get larger.
- **What nobody reads costs nothing.** Looking at the zeros that stand in its place took 1.4 s of processor time for every 4 GB, and filling them in came on top.
- **Reading with as many threads as there are for the rest.** It was a quarter of them, so a single one with four processors, and 60% of its time went into checksums.

**What didn't pay:**
- Not comparing at all: 20 s instead of 31 at that point, but 201 MB more in the archive instead of 15.7.
- Leaving out groups of which less than 64 KB are wanted: that is every second step, but only a fifth of the work, and the archive grows by 8% more. They are no guesses at far places: what was in the same place is often stored as a copy of something else.
- Keeping unpacked blocks for the next group: 3.3 GB are unpacked, and it would be 2.4 GB if none came twice.

**On a real PC** (Windows 10, 215 GB in use, on for hours, with another program for backups): three things that no virtual PC had shown.

- The journal of 32 MB went back three hours only. As the rule asked it about everything, each backup read the whole drive. Since then the numbers in the files' own records count, and a position noted at the last shutdown. 18 minutes became 70 seconds, also after the journal has run over.
- The driver of Veeam writes to its `.vct` file past NTFS, and a check found that as the only megabyte of 197,527 that had been missed. Such files have the attribute "system", or a defragmenter would move them. So files of the system are read each time again, as they were before the next paragraph, but not what only lies in a folder of the system. That takes `Winre.wim` back out of the first table.
- Any other program may do something like that. So the first check, which reads and compares everything, comes after three days and not after a month.

**What is read although nothing has changed.** Files of the system were never taken over, and neither was anything in a folder of the system. But that attribute says nothing about how a file is written. Only 215 files on the disk of a Windows 11 have it, and most of the rest was read because of a folder: fonts, and what lies below `ProgramData\Microsoft`. Now it's a question of what the file is (16.5 GB in the image, one run each):

| | before | now |
|---|---:|---:|
| read of an unchanged disk | 2,554 MB | 1,170 MB |
| second image | 3.3 s | 1.9 s |
| third image | 3.1 s | 1.3 s |
| compared by a check, without a difference | 13,528 MB | 14,917 MB |

What is taken over now, and why:

| Files | Size | Who writes them |
|---|---:|---|
| `Winre.wim`, the recovery environment | 791 MB | Setup and updates, as an ordinary file. Starting from it only reads it. The journal has its moves and its rights |
| fonts | 354 MB | nobody: the journal has no entry for any of 322 files |
| `ProgramData\Microsoft`, mostly Defender's | 325 MB | services. The journal has entries for creating, writing and closing the large ones |

What is read every time, and why:

| Files | Size | Why |
|---|---:|---|
| partitions without NTFS, and the edges of the others | 363 MB | there is nothing to ask |
| table of files, log, journal and the rest of NTFS | 231 MB | NTFS makes no entries for its own files |
| folders and other metadata | 34 MB | the same |
| the registry with its logs | about 170 MB | The kernel has it open from start to end. It has entries in the journal, but nobody can say that each change makes one. On a PC that runs, most of it has changed anyway |
| logs of CLFS (`.blf`, `.regtrans-ms`) | about 15 MB | a driver writes them, and some have no entry at all |
| `pagefile.sys`, `hiberfil.sys` and the like | not in the image | They are only left out at the top of a drive. Elsewhere, and under other names, they are read: memory and the drivers for crashes write to their places without NTFS |
| `bootstat.dat` | 0.1 MB | the program that starts Windows writes it before NTFS runs |

About 300 MB more would be certain enough, but are read all the same, because the archive has them in too many pieces or can't give them out as they are. Nobody has looked at which ones these are. The storage of shadow copies comes on top on a PC that is running.

**Virtual disks are written by a driver as well**, and a missed change in one of them would be bad. On a PC with Hyper-V, the journal has entries about overwritten and longer data for those of virtual PCs, and for closing them, so they are treated like any other file.

**What NTFS writes into its change journal** (Windows 11, small files of our own, on two drives):
- The first write after a file was opened makes an entry. Further ones of the same kind make none until it is closed, whatever the handle.
- The same goes for a file that is mapped into memory. Its date never changes, and the entry only comes when Windows writes the memory to the disk. Closing the handle isn't enough for an entry with `CLOSE`: that comes when the mapping has gone as well, even if somebody else writes to the file and closes it in between.
- Another date, compression by NTFS, `compact /exe`, sparse files, ranges set to zero, other streams, files put in the place of others, and a finished transaction: all of these change the number in the file's entry.

**What Windows does when it makes a shadow copy** (a virtual PC with Windows 11, 8 rounds with two copies each, files written in ten ways):
- 2,371 files had other contents in the second copy. All of them had a newer number, and a new entry in the journal in that copy. None was missed.
- In the first copy, the last entry of every one of these files had `CLOSE`, even if the file stayed open or mapped. So making a copy seems to close the entries, and the next write makes a new one. Microsoft doesn't say so, and only one version of Windows was tried. That's why Furl still reads files again whose last entry has no `CLOSE`.
- The journal in a copy can't be asked for with `FSCTL_QUERY_USN_JOURNAL`, but it can be read from its clusters like any file.
- Of 800 files that nobody had written to, 97 had another entry in the table of files. Nobody has looked at why.

**What others do.** Veeam's description of its way without a driver says that it compares digests of the table of files, and doesn't speak of files that are mapped or stay open. For large databases it recommends its driver.

**The first mistake in a real Windows.** A virtual PC made images of its own drive, a quick one and a check in turns. Three of five checks found a megabyte that had changed without a sign, each time the same one. Only its last 96 KB were different, and these belonged to the file in which Windows keeps the old contents for the shadow copy. Furl had compared that part when it began, and read it for the archive later, and by then Windows had written something into it. Now such a part only counts if it is the same both times, and nothing that lies beside this storage is taken over. In the five checks 66 GB were compared, and nothing else was different. A test with a disk that changes after the first look finds the same 1,048,576 bytes without the correction.

**Nobody has tried:** an older Windows, a power cut between two images, Fast Startup, BitLocker, chkdsk, defragmentation by Windows itself, encrypted and deduplicated files, and hard disks. That `bootstat.dat`, memory on the disk and logs of CLFS are written past the journal is an assumption, and all of them are always read.

### Testing an archive with many images (1 January)

`furl t` took 16 minutes for 11 versions of a drive in an archive of 6.5 GB. The time went into old groups that were unpacked again for every version. A later version copies from nearly all groups of the first one, far more than there is room for in memory, so each of its groups brought back what it needed: 6,464 of 6,963 times that a group was unpacked were for that, and 563 of 633 seconds.

Now a megabyte that comes from the very same places in the archive as an earlier one isn't restored again. The checksum of the first one counts for it, which is made from what came out in this run. Each file still has to have its own checksum, made of those of its megabytes.

The disk of a Windows 11 in a file, 11 versions with 150 to 600 changed megabytes each, 182 GB in all in 6.17 GB (lowest priority):

| `furl t` | Before | Now |
|---|---:|---:|
| 16 threads, two runs each | 291 and 294 s | 17.9 and 17.3 s |
| 4 threads, one run each | 633 s | 50 s |

- **Nothing is checked less.** Apart from what was unpacked again, both read the same number of blocks, 18,425. If a group has blocks that only such a megabyte would ask for, all of it is restored as before.
- **Damage** ends this at once, and all files that are left go the old way. So the same versions and files are named, but a damaged archive takes as long as before.
- Extracting doesn't get quicker by this: whoever extracts wants the contents, and of one version only.

## Tables of numbers

Measured numbers hardly ever repeat, so neither LZ nor sorting has anything to work with. A catalogue of stars (`sao` in Silesia, 259,000 records of 28 bytes) took 4.24 MB at `-3`. But it is not noise: all positions are multiples of a millisecond of time or a hundredth of an arc second, converted to radians. Coded as such multiples,
column by column, it takes 2.08 MB (`codec/columns`), in less than a quarter of the time that LZ needs.

Sizes in KB, in pieces of 1 MB: tables that were made up for this (`bench/tables.py` makes such ones), 2.4 to 8.8 MB each, and below them files that came with programs, chosen by chance:

| | LZ | columns | |
|---|---:|---:|---|
| track of a GPS receiver: time, position with seven decimals, height, speed | 2,410 | 904 | -62% |
| prices with two decimals, number of pieces | 1,566 | 761 | -51% |
| four channels of an instrument with 12 bits, in volts | 1,368 | 719 | -47% |
| points in millimetres, with colours | 2,145 | 1,693 | -21% |
| temperatures with one decimal | 171 | 116 | -32% |
| sorted keys, references, sizes | 1,139 | 887 | -22% |
| random floating point numbers | 2,042 | 2,042 | |
| colour tables of cameras, five | 691 | 542 | -5 to -29% |
| compressed textures of a game, 28 | 21,042 | 20,845 | 0 to -14% |

- **Finding the records.** Bytes are more often the same a record apart than elsewhere. In a table that holds in three windows alike, in programs it changes from place to place. Then 512 records from four places are priced with the real models: every byte by itself, with the one beside it and the one above; every field of 2, 4 and 8 bytes that could begin anywhere,
  in both byte orders, as whole or floating point numbers; and the cheapest way through a record wins, wherever it begins.
- **Finding the unit.** Euclid's algorithm on the smallest distances between sorted values, with an eye on how large the error gets, then more and more exactly with larger distances, and in the end by least squares. Eight groups of distances have an opinion each, because real tables have odd values in them (-9999 for "nothing measured"), and a single one spoils the
  result. If the unit is nearly one divided by a whole number, it is that: then decimals come out without any correction. How a number was calculated shows in its last bits; two to three bits of correction are left in the star catalogue.
- **Keeping out of the way.** The first version made Fast 25 and Balanced 17% slower for programs, which are full of structures that look like tables, all of them in vain. In real tables single bytes, told from those above and beside them, take 0.4 to 1.3 times what the quick codec makes of them. In programs it is 1.6 to 2.9 times, because LZ finds more there. The quick
  codec comes first now, and with the limit at 1.25 most candidates are gone within a millisecond.
- **At `-1` everything waits for a decision.** There `go.tar` still took 13% longer to pack (31 runs): 195 stretches between texts were looked at, and a sample was sorted, though that level never sorts. Now pieces below 32 KB are left alone, records several times as long as a hopeless one are not tried, and if a sample leaves it
  open, whoever packs the block tries both ways and keeps the better one. `go.tar` takes as long as before, programs 2 to 4% longer.
- **Choosing.** The more LZ finds in a sample already, the less that sample says about what it finds in everything. A table has to be clearly better for that: 5, 20 or 40%, by how far LZ gets. In between, a sample four times as large tells whether LZ and sorting go on gaining with more data. No set got larger by it.
- **Whole archives** of the tables that `bench/tables.py` makes, `dev` and this branch, KB:

  | | `-1` | `-2` | `-3` |
  |---|---:|---:|---:|
  | track of a GPS receiver | 1,610 / 452 | 1,394 / 452 | 1,158 / 451 |
  | prices | 988 / 382 | 761 / 382 | 737 / 381 |
  | points with colours | 1,409 / 902 | 1,245 / 899 | 1,212 / 892 |
  | sorted keys | 667 / 434 | 544 / 432 | 571 / 431 |
  | noise | 1,094 / 1,030 | 1,018 / 1,019 | 1,017 / 1,019 |
  | four channels with 12 bits | 403 / 403 | 399 / 398 | 389 / 389 |
  | temperatures | 117 / 117 | 69 / 69 | 63 / 63 |

  The last two are no smaller: what an instrument measures in several channels was taken for samples before, and temperatures are sorted, which is close enough in a sample that columns do not get their chance (they would save another 7 to 16% of a file that has shrunk to 4%).
- **Rows that come again.** No set has any, so it took made-up tables to see that: a small sample was sure of a table, but LZ finds what comes again wherever it is, and `-3` made 574 KB where it had been 237. The survey marks one place in 256 of everything that is not text. `Recurring::saved` counts how many of the marks need not be stored
  again, all but the first of each kind, and such tables lose half as much again as it says. At `-2` blocks see only themselves, so what comes again goes the way that sees
  everything (`Fate::Scattered`). With every way forced for 24 of them, `-3` takes the best one or one that is up to 7% larger. At `-2` parts of a file may go different ways, which costs up to 45% against the best one, but all are smaller than before. KB, for 3.6 MB of rows of 24 bytes:

  | rows | marks saved | `-2` before tables | now | `-3` before tables | columns | LZ | now |
  |---|---:|---:|---:|---:|---:|---:|---:|
  | up to 12 at a time out of 12,000 | 76% | 702 | 232 | 237 | 574 | 231 | 231 |
  | the same out of 40,000 | 55% | 1,309 | 485 | 504 | 588 | 476 | 476 |
  | the same out of 100,000 | 36% | 1,554 | 594 | 835 | 593 | 784 | 593 |
  | two versions, one row in ten changed | 30% | 1,502 | 654 | 731 | 512 | 688 | 512 |
  | five versions | 57% | 1,237 | 372 | 384 | 512 | 367 | 367 |
  | ten versions, one row in fifty changed | 77% | 407 | 166 | 169 | 453 | 161 | 161 |

  At `-1` that last one was 20% larger than before (628 KB). There, too, no estimate is good enough: twins of a table, which lie apart in a folder of other files, were taken for tables although matches have the second one for next to nothing (source maps in `wide`, 10% larger). So if several
  tables are going to share a block, they are tried together, both ways (`Neighbours`), which is exact, and only happens where there are such tables. Now no table and no kind of `wide` gets more than 0.14% larger at `-1` than before tables were known. Whoever tries exactly also has to decide: the answer
  of the larger trial at `-3` was forgotten where the small one had called it a tie. Nothing in the sets gets smaller if other data that comes again takes that way at `-2` as well: only 3 MB of `silesia.tar` have much of it, and sorting is best there.
- **What it costs.** 2.5 ms to look at a megabyte that is a table, 7 to 8 ms to code or restore it. silesia.tar is 5.3% smaller at `-3`, 4.9% at `-2` and 5.7% at `-1`; there it takes 5% more time.
- Left for later: numbers told from the field before (highest and lowest price), differences in two directions, tables whose records have several sizes.

**Sorting tables.** The tables of a database (`osdb`) went to LZ at `-3` because both ways were close in the small sample. If they are, half a megabyte from 16 places decides now, as long as all of it is of one file: osdb 14.6% smaller, silesia.tar 1.1%. With blocks of 16 MB instead of 4 another 3.9 and 0.2%. Sorting tables forwards instead of backwards: 0.4% better for osdb,
worse for the rest.

**Data that nothing was made with** (27 December). 162 kinds from installed programs and development kits, a megabyte or two of each (`wide`), `dev` and this branch: the mean over all kinds is 1.1% less at `-1`, 1.2 at `-2`, 1.3 at `-3`, and `-4` is another 7.7% smaller than `-3`. Of the 155 kinds
in `blind`, which nobody had looked at before all of that was finished, it is 1.2, 1.0, 1.2 and 7.0%: nothing was made to fit the test data. The largest gains besides
tables are PNG (10%), DDS (7), tracker music (7) and shaders (6). Larger by more than 0.2%: at `-2` neural networks (0.6%) and OneNote (0.5), at `-3` those (0.8) and packages of apps (1.3). Weights of neural networks are noise with a few bits of order, for which models that count learn a little too fast in
the end; the packages are a tie between sorting and LZ that goes the other way.

**The order in TAR files.** Folders are sorted by type and name, TAR files are taken as they are. The same TAR files with their members sorted like that: py.tar 0.7% smaller at `-2`, go.tar 0.9% larger; at `-4` 0.4 and 2% larger. So that is not why TAR files of source code stay 19% larger than folders at
`-2`: small blocks are.

**Streams of DEFLATE that come twice.** Of 60,000 streams in `packages` 4,548 have the very bytes of another one, 5% of what is packed and 11% of the contents, but in `packages2` it is 0.4%. The same content packed in another way: 11 streams of 77,000. So there is nothing to be gained for the size, and
little for the time.

**Does Balanced choose well?** Every set packed with one way ruled out at a time, and the best of all put together: Balanced could save 0.04% by choosing perfectly, Maximum 0.27%, nearly all of it the tables above. So choices are not where anything is left.

### Larger sorted blocks for large texts at Balanced (29 December)

With 1.6 `-2` made `enwik8` 5.1% larger than 7-Zip Ultra does: up to 64 MB of text go the thorough way, more than that was sorted 2 MB at a time. Chosen with other parts of Wikipedia (100 MB each) and 380 other sets, confirmed with 26 sets that nothing was chosen with (VLC gets 0.5% smaller, nothing gets larger) and with `enwik8` once at the end:
26,057,630 bytes before, 24,439,660 now, 24,799,463 with 7-Zip Ultra in 52 seconds.

| Blocks of | 4 MB | 6 MB | **8 MB** | 12 MB | 16 MB |
|---|---:|---:|---:|---:|---:|
| Wikipedia, three parts | -3.2 to -3.8% | -5.0% | **-6.3 to -8.1%** | -8.1 to -10.4% | -9.4 to -11.6% |
| Silesia | -0.8% | | **-1.6%** | -1.9% | -1.9% |
| all text, not only prose: Rust, Python, Go | | | -3.1, -0.9, -0.6% | | |

- **Only prose.** Source code gains little by it and would take 15% longer to pack (Python), and what files have in common lies farther apart than 8 MB anyway. A block is large if most of what has room in it is prose.
- **Threads.** 100 MB are 12 such blocks. With one thread for each, packing took 27% longer with 24 threads. So all steps are shared: words and repeats piece by piece, the sort by four threads, the coder part by part. Helpers only come when no block is waiting to be begun: if they came first, 4 threads would take 7% longer.
- **Memory.** Each block needs 40 MB to work in. When every block took that anew, 24 threads spent 27% more processor time on 900 MB of text, waiting for Windows to hand out the pages. So large blocks work in the arenas that all other tasks use, no more than 12 at a time. An arena must go back as soon as nobody needs it any more: when large blocks counted as four in what is left to do, all of them went back at the very end, by one thread, and that took 50 ms.
- **What it costs.** On 12 cores, in milliseconds with 24, 8 and 4 threads:

  | | 100 MB, 2 MB at a time | 100 MB, 8 MB | 900 MB, 2 MB at a time | 900 MB, 8 MB |
  |---|---:|---:|---:|---:|
  | to pack | 197 / 294 / 518 | 214 / 312 / 512 | 1,352 / 2,359 / 4,404 | 1,488 / 2,356 / 4,255 |
  | to unpack | 116 / 184 / 329 | 121 / 188 / 340 | 769 / 1,429 / 2,660 | 854 / 1,448 / 2,819 |
  | memory to pack, MB | 353 / 148 / 98 | 540 / 352 / 199 | 635 / 377 / 310 | 1,218 / 610 / 425 |

  With many threads the caches are the limit: a sort of 4 MB of symbols needs more than its share of 16 MB for three cores.
- *16 MB* would save 3% more, but unpacking takes 18 to 35% longer at any number of threads, because the table for undoing such a sort has no room in the cache.
- *Fewer blocks at a time*, one for every three or four threads, need as little memory as before, but take 4 to 13% longer, with 4 threads 40%.
- *The thorough way for all of it*, with samples and in small blocks, took 45% longer: every step has to be done for all of the text before the next one begins.
- *To take long repeats out* before the sort, from 192 bytes on, is worth 1% for articles that programs have written (32 bytes, as the direct way does it, cost that), but it takes 4 ns for every letter to look for them in all of the text.

## Photographs

Measured on the 36 photographs of `media` (29.08 MB, 28 baseline with a mark after every row of units and 1 bit per dot, 8 progressive; two of them twice) and,
to check it, on 765 pictures that belong to programs of a PC (74.7 MB, 81 progressive). Lepton is Microsoft's port to Rust. "Of the scan" is without
the heads of the files.

| | 36 photographs | 765 others | one thread, pack / unpack | 32 threads |
|---|---:|---:|---:|---:|
| 7-Zip -mx9, Furl 1.4 -3 | 25.54, 25.57 MB | | | |
| Lepton | 21.65 | 59.97 | 7 / 6 MB/s | 55 / 60 |
| Furl's own coder, every picture by itself | 20.38 of the scan | 57.44 of the scan | 7 / 8 MB/s | 138 / 156 |

Whole archives at `-3` against 7-Zip `-mx9`, each unpacked again: the 36 photographs 18.72 instead of 25.54 MB (26.7% less; two of them come twice), the 765 others 57.92 instead of 71.45 (18.9%), and `photos2`,
which nothing was tuned with, 30.12 instead of 37.98 (20.7%).

- **What it is made of.** Lepton's contexts with single adaptive bits, or symbols of four bits whose models are mixed? The first try with the latter, and three simple contexts for each, was
  already within 2.5% of Lepton. What made the difference, in percent of the first 28: to know that the last number of a block is not zero 1.2; the size and sign of the edges
  (coefficients of the first row and column) from the neighbours' borders 2.3; the mean from both borders and seven neighbours with a filter that tunes itself 3.1; to code the inner
  numbers first, so that the guesses for the edges know them, 1.1; more neighbours in the block itself 0.5.
- **What hardly matters:** finer classes for large numbers 0.05%, another rule for how quickly models learn 0.3, weights that learn at every symbol instead of every eighth 0.1 to 0.2, the
  second component as a neighbour of the third 0.1.
- **Fewer models.** One model for each symbol instead of three or four: 3% larger for the first set, 5 for the second, whose pictures are small, and only a third quicker.
- **The file's own pairs** of run and size, the 15 most frequent as one symbol, with what the neighbours have from there on as context: 78% of the first set and 84 of the second,
  against 70.5 and 77.9%, with a little more than half as many symbols.
- **Parts.** Cut into parts of 256 KB that know nothing of each other 1.3% larger, of 600 KB 0.5%. Small pictures that share a block: 0.6 to 0.9% smaller.
- **Progressive pictures.** All 89 were written exactly as libjpeg does it: runs of ended blocks as long as possible, and nothing else has to be remembered.
- **In step.** Silesia has four small JPEG pictures inside of `mozilla`. Taking them out made the archive 1.4% larger at first, because all numbers of 16 bits behind them moved by an odd
  number of bytes. With other bytes behind a picture that fill it up to a multiple of 16 nothing is lost.
- **Pictures that are nearly copies.** `go` has 26 small variants of the same few pictures. No lane sees a photo, so whatever repeats one was stored twice, and the archive grew: `go`
  by 12,280 bytes (0.06%), `go.tar` by 26,263 (0.13%). The search for repeats knows all of these places already, also those that it leaves to LZ. A photo of which copies fill more than about a fifth
  is left to them now, and the copies are taken: `go` -15,008 bytes against no models for photos at all, `go.tar` -14,160, and `photos2` 74 KB smaller than before. Photos of less than 1 KB are
  left alone; with 3 KB as the limit `go` and `py` lose some kilobytes, with 256 bytes `silesia.tar`.
- **Pictures of a screen (29 December).** An old Word file with ten of them came out larger at `-3` than at `-2`. Areas of one colour or pattern make the same packed bytes again and again: one picture of 201 KB took 74 KB with models and 44 with the search for repeats. In KB at `-3`:

  | | before | each by itself | up to 13% behind | up to 20% behind | **all of a file together** | 7-Zip `-mx9` |
  |---|---:|---:|---:|---:|---:|---:|
  | old Word files | 571.7 | 465.4 | 448.5 | 448.5 | **448.5** | 463.3 |
  | video out of JPEG pictures | 1,129.9 | 1,129.9 | 1,088.9 | 1,062.3 | **1,062.3** | |
  | OneNote | 2,050.0 | 2,050.0 | 2,054.8 | 2,062.3 | **2,050.0** | |

  How close a picture is by itself says little: what counts is what those of one file have in common. Pictures of less than 8 KB are left out, because one of 2.4 KB saved 270 bytes and changed how the 220 KB around it were judged, which cost 8.5 KB. It is rare: 976 public files, most of them documents (`govdocs1-001`), get 0.02% smaller, photographs, programs and packages not at all, and nothing gets larger.

  *To try both ways in full* beforehand was right about the sizes and far too slow: a folder with sounds and photographs took 705 instead of 500 ms with 24 threads, as everybody waits for the largest picture in question, and with 4 threads it had not looked like much (1,497 instead of 1,307). Of 438 pictures that repeat themselves at all, the quick
  codec tells within 3% what the full search makes of them, and where it left more than 75%, models were ahead of all 261. So models are only asked about the rest, about 8 parts of 8 KB of each. That decided 2 of 64 other pictures differently, for 14 KB of 6.9 MB. Three sets of photographs now take 0 to 2% longer with 4, 8 and 24 threads, and the old Word files 142 instead of 101 ms, because their pictures go through the thorough search.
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

- **A quicker step.** The filter for pictures learns too slowly for sound: with a step of 0.08 instead of 0.04 the 16 bits took 1.4 to 1.6% less, `media` 0.26%. The next point has replaced that.
- **Least squares.** Sounds of programs are full of clean tones, which a filter that tunes itself follows badly: neighbouring samples are so alike that most of what tells them apart gets hardly any weight. To
  solve for the best 24 weights again and again, from the products of all inputs, made the 16 bits 14% (-2) and 18% (-3) smaller at once. Good constants made 3.7% more of the sounds in `media`: what is older has to be
  forgotten much sooner than simulations had said (0.6 instead of 0.88 for every 64 samples), 100 on the diagonal instead of 0.5, and a step of 0.05 for the small filter behind it, which gets what the
  first one leaves.
- **How often to solve.** After every 128 samples instead of every 64 archives are 0.04% (`media`) and 0.11% (`wav`) larger, and packed 6 to 9% and unpacked 7 to 10% quicker. After every
  256, as it is now, `media` gets another 0.15% larger and `wav` 0.05% smaller, and both unpack 5% quicker, which `media.tar` needed to keep up with zstd at `-2`. From 512 on nothing gets quicker any more. What is older counts 0.2 times as much then; 0.1, 0.3 and 0.45 make 0.04 to 0.2% more in all.
- **What that costs.** With a solution every 128 samples one thread packs 66 MB of 16 bits in a second and unpacks 75, of 24 bits 76 and 93, of floats 106 and 129. A sample took 104 cycles to pack and 84 to unpack before; with a solution every 64 samples it was 145 and 129. Most of the sums need not be added up: the products of two inputs are nearly those of
  their predecessors, but for the first and the last. That is only quick when the sums lie along the diagonals, so that nothing has to be read again right after it was written. To solve for both
  lanes at the same time, row by row in turns, brought nothing; to move the equations around instead of building them where they are used took 1.6 times as long.
- **Did not pay:** more on the diagonal for sounds with larger errors (-0.03% on noise, +0.05% on others). In a simulation 48 inputs instead of 24 gave 0.1%, and a second filter with 256 inputs 1.1% for
  about 70 more cycles per sample. Contexts relative to the usual size of errors: 0.04 to 0.1% for sound, but `mr` 0.2 to 0.3% larger, so pictures do without.
- **24 bits and floats.** Of larger samples the upper 24 bits are predicted. Floats become whole numbers when they are doubled often enough; where they are not, all of them are often multiples of one number, because somebody
  has changed the volume or divided by 32,767. The smallest distance between two of 8,192 sorted samples gives a first idea of it, and every sample narrows it down. What does not fit goes into a list: without that, the
  44 bytes in front of a sound were enough to spoil it (227 KB instead of 87 for one of 425).
- **Heads instead of guesses.** What a WAV or AIFF file says about its samples is right, and where they end nobody could guess. That made `wav` 11% (-2) and 7% (-3) smaller, `media.tar` 4.9% at -3, where several sounds
  had shared a piece. At `-2` known sounds are packed as such without a trial: to ask for every piece took time and gave 0.8% more. At `-3` LZ has to
  need less than a quarter of what the numbers do in the sample, which a pure sine wave in `py` does; before, `wav` was 0.8% larger at `-3` than at `-2`.
- **WAV headers inside programs (29 December).** Programs that record sound contain a WAV header with an unlimited length. `-3` and `-4` look for sound everywhere, so since 1.5.0 they packed the rest of such a program as
  sound. The samples were clear (LZ 10 KB, sound 37, out of 41), but LZ only won if it was 4x better. A 16.3 MB Linux program came out at 9.85 MB, compared to 3.35 at `-2`. None of our test sets showed it, only one of our own
  test programs. Now a header with an unlimited length only counts at the start of a file, and if LZ does better on the sample, the whole piece is tried both ways: 3.07 MB. There is also a safety net for all numbers:
  if a block comes out 25% larger than its sample promised, LZ gets a try as well. It costs nothing when the sample was right, and made Unreal assets 3 to 5% smaller.
- **Guesses are dangerous.** `bigfolder2`, a toolchain with its object files, became 0.33% larger at `-2` and 0.24% at `-3`: tables and debug information look like samples of three bytes, 40 KB from the middle of a megabyte even prove it, and
  the rest of the megabyte is something else. A guess at larger samples now has to beat LZ on a sample made of eight stretches of 8 KB from all over the piece. It loses none of 52 sounds without heads
  (60.1 MB before all of this, 37.5 now), and hardly anything is left of the growth. Three stretches of 16 KB were not enough, neither for the one nor for the other.
- **A cheap look first.** To try 22 layouts on every piece took 0.5 ms each time. The highest byte of a sample differs much less from the one before than a lower byte does. That rules out nearly everything in two microseconds.

### Borders and ties

Found on the way, while asking why some sets grew:

- **Files inside of TAR files** have borders as well. Pieces end there now if they are 256 KB or larger, as they do at files in folders: `silesia.tar` 0.16% smaller at `-3`.
- **No trial across files.** One trial decides about 4 MB of neighbours. When it was half of `osdb` and some crumbs of `samba`, both went the wrong way. At `-2` no trial goes beyond the border of a file of 1 MB or more: `silesia.tar`
  -1.1%, `e-dll` -2.4%, `packages2` +0.06%, `bigfolder2` +0.04%. With 2 MB as the limit `bigfolder` was 0.1% larger, with 8 MB `silesia.tar` 0.4%. At `-3` it does harm (`packages` +0.16%), because LZ sees everything there
  and loses what goes elsewhere.
- **A sample says little about data that repeats itself.** Import libraries shrink to 3% in 128 KB, sorted a little better than with LZ, but LZ has all of them in its window at `-3`. If less than a tenth is left, sorting has to be ahead by 20% there instead of
  3: `packages2` -0.55%, `packages` -0.09%, `wav` -0.30%, `bigfolder2` -0.07%, `py.tar` +0.03%. With 40% `py` lost 0.2%.

## What the strongest other programs show (30 December)

Silesia, file by file, in bytes. Furl 1.7 measured here, the others as their authors publish it:

| | Furl Maximum | Furl Ultra | flz 2.3 `-smax` | silpack 0.2.0 |
|---|---:|---:|---:|---:|
| dickens, novels | 2,301,187 | 2,255,907 | 1,852,233 | 1,777,562 |
| mozilla, programs for Alpha | 11,942,300 | 10,271,497 | 6,084,094 | 3,919,142 |
| mr, scan of a head | 1,802,289 | 1,802,289 | 1,357,074 | 1,175,471 |
| nci, molecules | 1,302,530 | 1,266,780 | 337,300 | 143,639 |
| ooffice, a program | 1,819,041 | 1,678,310 | 1,287,212 | 1,009,996 |
| osdb, a database | 2,300,401 | 2,209,397 | 1,815,763 | 76 |
| reymont, a PDF | 1,015,247 | 970,242 | 719,139 | 515,515 |
| samba, source code | 3,142,614 | 2,745,151 | 1,762,531 | 1,445,737 |
| sao, stars | 2,075,002 | 2,075,002 | 1,866,129 | 1,806,567 |
| webster, a dictionary | 6,891,314 | 6,717,835 | 4,745,181 | 4,110,151 |
| x-ray, a picture | 3,530,114 | 3,530,114 | 3,449,983 | 3,394,300 |
| xml | 387,945 | 347,913 | 256,401 | 210,519 |
| **All of them** | **38,509,984** | **35,870,437** | **25,533,040** | **19,508,675** |
| Pack / unpack all of them | 1 / 0.3 s | 4 / 1.6 s | 11 / 10 min | 28 / 27 min |

- **[silpack](https://github.com/Eppie/silpack/tree/v0.2.0)** (C++, MIT) is tuned to this data: it has code of its own for each of the twelve files. For osdb it stores how the made-up table was generated, in 76 bytes, and for the molecules it works out a checksum in every record. So it shows how much there is to find in these files if somebody looks for weeks, and says nothing about other files. What is general in it are small neural networks that learn along the way, at 130 KB a second.
- **[flz](https://github.com/kznsq/flz)** (C++, MIT) takes any file, but needs up to 14 GB of memory for this. Since [version 2.2](RESEARCH-2026-12-24.md#flz) it has got better at numbers in tables, at programs and at PDF text, and runs on Windows. Worth taking: raw photos that a camera has compressed, a Canon CR2 to 77%, and H.264 video, screen recordings to 57–86%. Furl gets next to nothing out of either. Both are on the [dream sheet](DREAM-SHEET.md#what-comes-next).
- **[Asym](https://github.com/Beratcyln/Asym)** 1.0 (Rust and C++) is under the GPL or a paid licence, so nothing of its code can go into Furl. On the 25 MB that its own benchmark makes, with 8 threads: 5.53 MB at Fast, 5.34 at Balanced and 4.68 at its highest level, against 5.07, 5.03 and 4.96 with Furl, and 0.3 to 5 seconds to pack against 0.1.
  Its lead at the top comes from second differences, how the difference between two numbers changes. In a rough estimate with 31 kinds of our own files, that and third differences only paid for fields of floating-point numbers, such as height maps: 27% less than Furl makes of them today. A step for the [recipes](DREAM-SHEET.md#recipes).

### Furl in the two public lists

Matt Mahoney's lists rank hundreds of programs by size: the [first gigabyte of Wikipedia](https://mattmahoney.net/dc/text.html) (`enwik9`) and [Silesia](https://mattmahoney.net/dc/silesia.html).

**Silesia:** 57 of its 330 entries are smaller than Ultra (35.9 MB). Apart from silpack and flz, all of these foretell every bit with many contexts, the PAQ family above all, and take minutes. The best one without that is xwrt with 41.8 MB, and Maximum makes 38.5. Zstd's best entry is 53.3 MB, 7-Zip's 48.8.

**Wikipedia:** 103 of 239 programs are smaller than Ultra, 109 than Maximum and 120 than Balanced. Here Furl has more to learn. These are the smallest for the time they take to unpack; Furl was measured on a PC of ours with 16 threads, the others by their authors:

| | MB | ns for a byte to pack | to unpack | Memory in GB |
|---|---:|---:|---:|---:|
| Furl Fast | 277.7 | 0.7 | 0.3 | |
| Furl Balanced | 213.1 | 1.8 | 1.1 | |
| Furl Maximum | 200.3 | 3.6 | 1.5 | |
| Furl Ultra | 196.5 | 27 | 6 | |
| zstd 0.6.0 `--ultra -22` | 215.7 | 701 | 2.2 | 0.8 |
| lzham 1.0 | 202.4 | 1,096 | 6.6 | 7.8 |
| **bsc 3.25, blocks of 1 GB** | **164.0** | **23** | **8** | **5** |
| glza 0.12 | 161.7 | 11,771 | 9.4 | 15 |
| bsc-m03 0.4.0, blocks of 1 GB | 160.4 | 160 | 135 | 13 |
| mcm 0.83 | 144.9 | 394 | 281 | 6 |

bsc sorts text as Furl does, but all of it at once, where Furl sorts 16 MB at a time. That is most of the difference, and it costs memory: five bytes for each byte of the block. So larger sorted blocks are the next step for large texts. They need a new version of the format, as version 5 ends at 16 MB.

## OpenZL (31 December)

[OpenZL](https://github.com/meta/openzl) comes from Meta, from the people behind zstd, and has been public since October 2025 (C, BSD license). It's not a program for any file, but a kit for data whose structure somebody knows: a description says which columns and numbers there are, and from that OpenZL puts together simple steps, some 30 kinds of them. A trainer can find the best order with samples. Each file says itself which steps were used, so one decoder reads them all. That's the same idea as our [recipes](DREAM-SHEET.md#recipes).

The star catalogue `sao` is the example on its home page. The numbers of zstd and xz there are the ones we get, so it's the same file:

| | Size | Times smaller |
|---|---:|---:|
| zstd -3 | 5,531,939 | 1.31 |
| xz -9 | 4,413,868 | 1.64 |
| OpenZL, as its page says | about 3,520,000 | 2.06 |
| Furl Balanced | 2,075,002 | 3.49 |

Furl is so far ahead because it sees that all positions are multiples of a small unit, see [Tables of numbers](#tables-of-numbers). It isn't a fair fight, though: we developed that with this very file. The page gives no other sizes, so this says nothing about other data. Speeds can't be compared, as nobody knows on which PC theirs were measured.

**What we can learn from it**

- **Its list of steps** is a good check for ours. Worth a trial for recipes: a list of the values if a column has only a few different ones, searching for repeats in whole numbers instead of bytes, dividing by what all numbers have in common, numbers written as text, and packing columns together that look alike.
- **How it finds the order of steps:** it groups columns by what they cost together, and tries combinations with a genetic algorithm. It does so once, with samples. Furl has to find a recipe while it packs, in a tenth of the time at most.
- **As a yardstick:** in the trial of recipes, OpenZL gets one folder of each kind to learn from and packs the other one.

**Why Furl doesn't simply use it:** its files stay readable "for at least the next several years", and an archive has to open forever. Its documentation also says 500 MB at most in one piece, up to ten times as much memory as data, and limited support for the compiler that Furl uses on Windows.

## Looking for mistakes

- **Sizes say nothing about archives.** Copies of previews in photographs came from the wrong place for a day, in every archive of the 36 photos of `media`. Tests, fuzzer and all comparisons of sizes passed: test photos
  had no previews, and `tools/sizes.py` never tested what it had made. It does now.
- **Made-up files that have nothing in common hide mistakes.** Furl 1.5.0 made archives at `-3` that nobody could open, and said that all went well (found by nyulb, pull request 12 on GitHub). A copy that was taken already reached fewer than 64 bytes into a
  photo, and another one was put over these bytes. Hundreds of tests and the fuzzer had packed and unpacked photographs, but each one was in one place only. In folders where the same pictures lie in several places, with other neighbours each time, one archive in eight was damaged at
  `-3` (43 of 360 made-up folders), none at the other levels. `a_folder()` makes such folders now, for `files_in_several_places` and for the stage `folders` of the fuzzer, which finds the old mistake within seconds.
- **Whoever is lenient hides mistakes as well.** The reader opens those archives now, and with that all tests of whole archives passed without the correction, too. So the packer reads what it has made with the strict rules (`can_be_opened`), before the archive takes its place: for
  500,000 files and 100,000 copies that took 84 ms. To see whether a test finds something, take the correction out once.
- **Two archives of the same files** (31 December). 9 of 24 archives of `packages` at Ultra were 662 bytes larger than the others, with 1.7.0 and 1.7.1 as well. When Furl doesn't recognise the program that packed some data in a file, it leaves that data packed. Nothing was written to the place for its contents,
  but the words found there still counted for the dictionary. The tests with other numbers of threads had too little data to show it. Now a test and the fuzzer leave something in memory on purpose, then pack the same files again and compare. Contents that had been written before Furl gave up still count: clearing
  these as well made old PowerPoint files 2.8% smaller, but ZIP files 2.2% larger.
- **Pages that nobody may touch** behind every block of memory (`tools/fuzz.py --guard`) take 1.5 to 4 times as long. Not with an allocation of its own for every block: 130,000 of them kept Windows busy for minutes after the program had ended. All
  blocks lie in one reserved range of a terabyte instead, and no place is used twice.
- **`cdb` makes up crashes.** With the debugger of the Windows SDK (10.0.22621.755) on Windows 10.0.26300, one run in 64 to one in 8 died while it packed a single picture, whatever the build, the released 1.4.1 as well, always with contents in memory that belong to another thread. A program
  of 60 lines without any of Furl, in which every thread fills memory of its own and looks at it, is right 160 times out of 160 by itself, and never in 160 runs with `cdb`: the upper halves of AVX registers of new threads get mixed up. With a
  debugger of 60 lines in Python that only passes events on, 1,072 of 1,072 runs were good. What only dies there is no mistake of Furl.

**Found by the fuzzer and by new contents** (27 December), the first two in released versions as well: a WAV file whose head says that it never ends (programs that record into a pipe write that) with photos behind it in the same TAR file or disc image. Both claimed the same bytes, and `can_be_opened()` refused every such archive at `-3`. A table of partitions whose chain leads back to
itself without any partition in it kept `furl m` busy for ever. Forgetting a version of an archive with a damaged list of files ended with "Furl has made a mistake". The first one only showed because a new kind of made-up contents (`Kind::Readings`) shifted all others. In one of some 2,000 damaged archives, adding a version ended with
"Furl or the disk has made a mistake", where the archive was damaged before: what is new was made of that. Now Furl looks whether the state before can be read (`is_damaged` in `ledger.rs`), and says what is true. Cases of the fuzzer are no tests for such things: a part of the contents comes from its own program, so case 570, which had shown the first one, shows nothing any more a day later.

**A review found seven mistakes in what is new here** (28 December), none of them in a released version. Each is corrected, with a test that fails without the correction. Why nobody had noticed:

- *An archive that keeps versions stayed at version 4 in its header when something of version 5 came into it.* Furl 1.5 took that for damage, went on from the page before, and would have written over the new version. All tests of old archives had looked at whether this Furl can read them, none at what an older one does afterwards.
- *A PNG picture that says it has 0 bits for a dot* ended Maximum with "Furl has made a mistake". Made-up pictures always had a head that made sense, so the fuzzer never saw one that did not. One in eight lies now. My first test for it did not notice anything either: its pictures were too small to be opened at all.
- *A disk with an unknown table of partitions* came into the image with 16 MB at either end, as everything else passed for a gap; *a failure when Windows is asked whether it can copy a drive* passed for a no; and *`Furl.sfx` of an earlier build* passed for the right one, as its mark had the version of Furl and not that of the format. In all three
  "I do not know" was taken for the answer that suited best.
- *Ultra stayed on* for an archive that had been made without it, while the app showed Maximum, and *the last file that just fits* into the memory for letters stayed closed.

**A second look at these corrections** the same day found four more:

- *The header was written once more in place*, and if the power had failed in the middle of that, all versions would have been lost. The fuzzer lets the power fail, but its disk only ever lost whole sectors, and a header is smaller than one; and it only had new archives, whose header nobody writes again. Now half of them
  are older ones, and a sector can be half written or full of rubbish. Without the copy that comes first it finds damaged archives at once, and it found a hole in the correction as well: if nothing but the signature got through, the rubbish behind it passed for a later version of the format.
- *Links behind links*: whoever agreed to pack what one link leads to also got what others in there lead to, without hearing of it. The test with links at random had nobody who is asked.
- *Drives that Windows fails to describe* were not copied, but read while in use, without a word. Nobody can make Windows fail at that in a test, so what follows from its answers is a function of its own now (`on_disk`), and the test makes up the answers. While that was written, another one came up: drives that are spread over
  several places were passed over in the same way.
- *An allowance in a test* that only Balanced needs counted for Ultra as well.

**A review from outside of both branches** (28 December) found ten mistakes, all of them real. What `dev` had is described in [the roadmap](ROADMAP.md) (task 18); these two were only here:

- *The image of a whole disk lost logical partitions.* What belongs to no partition only comes along with 16 MB at either end, and the table of a logical partition can stand anywhere in there. The test for disks in use had one table at the beginning, like all disks that one makes up without thinking of others. Now whatever
  is read to find the partitions is in the image, by construction, and 400 made-up disks have their tables anywhere, also those that have become larger and have their second table (GPT) in the middle.
- *`-q` hid that a drive was read while others wrote to it*, the exit code was 0, and `--keep` took earlier versions away, one of which may have been the last good one. The warning stood in the same function as the friendly words that `-q` is meant for.

What to learn from it: every one of these parts had its tests. What had none was how they work together, and what a tool does when it fails itself: the suite took a program that crashed when it was to list its tests for one without tests, and `bench/trial.py` said WRONG and ended with success.
A test that puts links, missing drives, exclusions, retention and cancelling together at random found two more mistakes within a minute, one of them in all versions since 1.5.0. And it found a hole in one of the corrections, which its author had taken for finished.

**Benchmarks that had compared nothing** (27 December, found by a review from outside). `bench/trial.py` and `bench/compare.py` compared what was unpacked with `filecmp`, which remembers results by name, size and time, also with `shallow=False`. All programs restore the time, so when several
unpacked to the same place in turns, only the first one was looked at. And folders called `.git` or `__pycache__` were passed over, of which `bigfolder` has one. `tools/alike.py` reads every byte, and has a test that the old way fails in four of six points. All twelve sets at all four levels, and `dev`
at `-3`, were compared again: 60 of 60 are right.

**Files with the same checksum aren't always identical** (29 December). While searching for a single flipped bit in a damaged page, two different bits both gave the right 64-bit checksum. The cause: the hash adds up sixteen 128-byte blocks before mixing them, so it misses some edits within 2 KB, such as two 8-byte numbers swapped in the same column, or a
count that moves from one number to another (3 and 4 become 2 and 5). Measured with made-up files of 64 and 256 numbers, 3,000 edits each:

| Edits that the checksum misses | 8-byte integers | doubles | 4-byte integers |
|---|---:|---:|---:|
| two numbers swapped | 5-6% | 5% | 0 |
| a count moves from one number to another | 3% | 1% | 0 |

Packing and unpacking were never affected: the packer compares bytes or keyed 128-bit fingerprints. But four places relied on the checksum to call two files identical:

- Extraction skipped files that already existed (unreleased). This could have left the wrong file in place without a warning.
- "Changes" missed such edits (unreleased).
- With several inputs of the same name, two files with the same name, size and date could be mixed up.
- If one of those files couldn't be read, its last copy could be dropped from the newest version.

All four had tests, but no test data with matching checksums. `lookalikes()` makes such files now, and the randomized version tests make such edits. Within minutes, that found another bug: an unchanged ZIP was listed as changed.

What the comparison costs:

- Extracting 914 MB (14,238 files) over identical files takes 1.3 s. Checksums alone took 0.7 s, writing everything takes 1.6 s.
- Within an archive, the index usually proves that two files are identical, because repeated data is stored only once. Small text files are the exception: LZ handles their duplicates, so they have to be unpacked. Adding a version of two folders that are copies of each other (2 x 914 MB) takes 2.1 s instead of 0.6 s.
- If only a few bytes are in doubt, the checksum is enough, because it only misses changes to two numbers in the same column (`would_show`).

**How long the tests take** (27 December). 373 tests took 112 s, with the processor at 100% but for the last 25 s, in which some long ones were left. The longest ones consist of parts that need nothing of each other (one way to pack, one number of threads), and are a test each now, with the same
contents. That alone changed nothing, because there was nothing left to be filled: 1,763 s of processor time for the tests, and 1,052 s in the system, with 63 million page faults. Every program had 32 threads, 16 programs ran at a time, and they waited for each other there. With half of the processors for each
program, in turns, it is 1,516 and 670 s, and the suite takes 85 s. A quarter of the processors: 86 to 93 s. Memory that is kept between the jobs of a test: another 6 s, not worth code of its own.

## The program in front of self-extracting archives

`Furl.sfx` is Furl's own small window with the decoders. Every such archive has it inside, so its size counts: 7-Zip's has 214 KB, WinRAR's 481 KB.

- The decoders alone, with what every Rust program has: 1,049 KB optimised for speed, 992 at level 2, 806 for size (`s`). For size they unpack up to 6%
  slower, because the hot loops are written out anyway. The rest is as small as possible (`z`): 66 KB less than with `s`.
- All of the app in there: 4.1 MB. With every way to unneeded pages cut off where it branches: 2.0 MB, and 1.6 without settings on the disk,
  Explorer, dragging and the pages behind an open archive. Of these, 195 KB tell how to unwind the stack, 106 are what the models for programs
  begin with.
- With the decoders of version 5 of the format, and all that has come since 1.5.6, it takes 2,063,360 bytes instead of 1,907,712.
- A plain dialog of Windows would save about half a megabyte, but does not know dark mode, large screens or the roll.
- To pack the program itself, as some do, was not even tried: virus scanners take that for what malware does.
- Windows' `d3d11.dll` takes `dxgi.dll` from the folder of the program if there is one, whatever the linker has been told (`/DEPENDENTLOADFLAG`). So the
  graphics libraries are only loaded after the program has forbidden that. Tried with fakes of all 4,047 libraries of System32 beside it.

## Speed

- **Pages of 64 KB cost more than they save** (27 December). Since 1.0 Furl asked Windows for them (`MEM_64K_PAGES`), as new memory costs half as much that way. So it does while a good part of the memory is free. But after some hours files fill it, and then Windows looks for sixteen
  pages in a row at every touch and finds none. To touch 16 MB of new memory in each of 32 threads took 24.2 ms with ordinary pages and 70.3 with those, while nothing was free; 13.3 and 14.4 ms with 23 GB free. Without them x64.tar, go.tar and py took 14% less time to pack at `-3` on average on one evening, and 24% less to
  unpack, `silesia.tar` with 8 threads even 33 and 39%. Three hours later, when more memory could be had, it was 5 and 2%. `-1` and `-2` got 2 to 21% quicker on that evening and stayed as they were later. It has never cost more than 2%, but for `-1` with 8 threads (3 and 9%).
- Stereo sound packed with either channel first: 0.3% between them for single files, up to 30% for a megabyte of a tar file. The filter that predicts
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
- **One thread that waits for memory** (29 December). Blocks of LZ are unpacked side by side, and at the end one thread fills in what they copy from each other, in order. For 72 MB of programs at `-3` that took 42 of 92 ms with 24 threads, and the others waited for it. Nearly all of that time it waited itself: for memory that other cores
  had written. The list of copies says beforehand where they lie, so what the next 64 need is fetched while the ones before are made. With 24 threads Windows programs unpack in 102 instead of 113 ms, `py.tar` in 186 instead of 199, VLC in 344 instead of 351; with 8 and 4 threads nothing changes. *A shorter list*, only with copies from other
  blocks and those that build on them, does not help at `-3`: they are so frequent that nearly all others build on them.
- **Threads that only start when there is something for them to do** (29 December): each one that takes a task starts another if more are waiting. With 32 processors, 30 files with 1.4 MB are packed in 37 instead of 41 ms and tested in 11.5 instead of 14; a single small file
  gains nothing, as that is the start of the program. The tests, which make thousands of small archives, were to get a fifth quicker by that and did not (263 s against 241 and 281 for `archives`). Left out.
- **A table that is sorted in vain** (30 December). `covertype`, 75 MB of numbers as text, takes 3.7 s to pack at Maximum with 24 threads, and 0.4 at Balanced for an archive that is 8% larger. The text is sorted in five blocks of 15 to 17 MB. The quick sort gives up on each of them after half a second, because too many rows agree for too long, and tries once more with one thread, which can
  only end the same way. Then a slower sort that does not mind repeats takes 1.5 to 2.5 s for each block, with one thread, so most of the processors have nothing to do. To leave out the second try only saves half a second. Not tried yet: to cut such a text into smaller blocks as soon as the quick sort has given up, so that there is work for all of them.

### What the system takes (27 December)

Of the processor time that Furl needs, 20 to 50% is not its own: `silesia.tar` at `-1` takes 0.8 of 1.5 s to unpack in the system, at `-2` 1.5 of 7.0 s to pack. Most of that are page faults: for memory that is touched for the first time, and for mapped files, page by page. One costs 0.3 µs with one thread,
2 µs with 32 that each have memory of their own, and 5 to 10 µs in Furl. With 8 threads the system takes 0.2 s at `-1` and 0.4 at `-2`, with 32 it takes 0.8 and 1.7. From 16 threads on `-1` does not get any quicker (149 and 146 ms), and `-2` hardly (283 and 267).

- Files that are not mapped but read into memory of the group: 3 to 12% slower to pack, as that memory is new as well. Written with `WriteFile` instead of a mapping: 20 to 60% slower to unpack.
- `PrefetchVirtualMemory` and `VirtualLock` on new memory, before it is touched: 3 and 7 times slower than to touch it.
- Not tried: pieces that are read into a buffer that every thread uses again, instead of 212 MB of mapped pages, and output that goes out of such a buffer where nothing copies from it later.

**Pages of 64 KB cost more than they save.** Since 1.0 Furl asked Windows for them (`MEM_64K_PAGES`), as new memory costs half as much that way. So it does on a PC that has just been started. But after some hours files fill all memory that no program uses: here nothing of 64 GB was
free, though programs could have had 11.5. Then there are hardly ever sixteen pages in a row, and Windows looks for them at every touch. How long it takes to touch 16 MB of new memory in each thread:

| ms | 1 thread | 8 | 16 | 32 |
|---|---:|---:|---:|---:|
| nothing free, pages of 4 KB | 1.8 | 8.0 | 12.9 | 24.2 |
| nothing free, pages of 64 KB | 13.5 | 25.9 | 38.5 | 70.3 |
| 23 GB free, pages of 4 KB | 1.1 | 1.9 | 4.5 | 13.3 |
| 23 GB free, pages of 64 KB | 0.6 | 1.3 | 3.3 | 14.4 |

Furl without them, in turns with the build before (medians of 5 to 11 runs, 32 threads):

| time | `-1` | `-2` | `-3` | `-4` |
|---|---:|---:|---:|---:|
| `silesia.tar`, pack / unpack | -5 / -3% | -1 / -9% | -24 / -30% | |
| x64.tar, go.tar and py on average, pack / unpack | -15 / -2% | -21 / -19% | -14 / -24% | -31 / -37% |

With 8 threads and 7 GB free, `silesia.tar` at `-3` still takes 33 and 39% less; only `-1` gets 3 and 9% slower.

**What it brings depends on the state of the memory, and can be nothing.** The numbers above come from an evening on which other programs were busy, too, and 11.5 GB could be had. Three hours later nothing else was running, 0.3 GB were free and 21 could be had. The same two programs, 9 to 15 runs in turns: `-1` and `-2` take as long
as before (0.1 to 1.8% more on five sets), `-3` 4.5% less to pack and 1.7% less to unpack, `-4` the same within 2%. Another quarter of an hour later, with nothing changed that anybody could see, it was 22% less to pack
and 14% less to unpack at `-2` on three small sets. So this takes away a bad case that comes and goes; with enough free memory nothing gets quicker. What could be won by keeping such pages is 1% of the time, so nobody asks for them any more. **All times that were measured before this have it in them.**
On Linux Furl asks for pages of 2 MB, which [does pay](#arm64-27-december).

What is left are 160,000 pages for `silesia.tar` at `-2` and 620,000 at `-3`, spread over all steps. The 394 tests take 105 s instead of 128.

### Less memory (27 December)

`tools/ram.py` shows what is in use at the moment when most is, by stage. A good part of it were blocks that nobody needed any more.

| | what it does | what it saves |
|---|---|---|
| The recycler gives way | before it asks the system for a block, it gives back as much of what has waited longest | `-3`: 20% of silesia.tar and py, 32% of x64, 36% of packages2 to pack; 9 to 18% to unpack. bigfolder2 at `-2` 1,526 to 1,346 MB and 2,146 to 1,517 MB, for 2 and 5% more time |
| Trials share memory | each way of a trial uses the same part of an arena (`stage()`) | py at `-3` 885 to 697 MB, go 798 to 598 |
| The far search in passes | see "Repeats across groups" | x64 at `-3` 489 to 399 MB, silesia.tar 1,167 to 1,023; with all three py at `-2` 787 to 590, go 971 to 590, packages2 at `-3` 3,113 to 1,400 |

Not worth it:

- **Earlier bytes that go as soon as their last reader is done.** `Lending` keeps what later groups need of one until the last of them is done. Replayed from the index of bigfolder2 (18 groups, 19,277 requests): 177 MB at most, 115 if every range went by itself, of 1,517 MB in all. In a folder with versions the last group often reads from all others, and nothing would go any earlier.
- **Fewer sorts at a time at `-2`.** 32 arenas of 15 MB are nearly all that silesia.tar takes there. With 24 sorts at a time and 8 threads for the rest the same work would fit into the same time, but every arena grows to what the largest task on it needs, so sorts would need arenas of their own, and both kinds together are no less.

**Files that are closed by others.** Of thousands of small files, the system or a scanner holds up whoever closes one, and the last blocks of a group only began when all of them were closed. Now as many other threads as there are write and close them, if there are at least 8 threads and 64 files: 2 to 12% less time to unpack folders of source code.

### Beside other programs (28 December)

`run_in_background()` puts the whole process into the lowest class for the processor, and its reading and writing behind that of all others. Measured on a PC with 16 cores, while `furl a -3` packs the same
folder again and again:

| | alone | beside Furl | beside Furl in the background |
|---|---:|---:|---:|
| 4 ms of work in each of 8 threads, 60 times a second: done after, 99 of 100 | 6.2 ms | 21.7 | 7.1 |
| later than the next picture | 0 | 3.4% | 0 |
| 64 KB from the same SSD, 99 of 100 | 0.5 ms | 11.0 | 0.9 |
| a program that keeps 32 threads busy itself: its share of the PC | 100% | 50% | 88% |

- Furl itself takes as long as ever if nobody else wants anything: `silesia.tar`, `go` and `x64` from a RAM disk within 0.2%. But 410 MB from an SSD that Windows does not have in memory take 0.64 instead of
  0.42 s. That is the price for the third line of the table.
- **Fewer threads on top of that** hardly change anything: 6.7 ms with 16, 6.4 with 8. What is left is that others share cores, caches and memory with Furl: `zstd -15` with 16 threads takes 8.9 instead of 4.9 s beside
  Furl, in the background or not.
- **Windows has a mode of its own for that** (`PROCESS_MODE_BACKGROUND_BEGIN`). It leaves a process 32 MB of memory at a time: to write to one gigabyte five times took 2.1 s instead of 0.26, with a
  million page faults. Useless for Furl.

### A changed archive waits for the disk (29 December)

Whoever adds to an ordinary archive waits until the new one is on the disk before the old one goes. What that costs, when a few bytes are added to an archive that holds one file that cannot be made smaller, on an NVMe SSD, with and
without the wait in turns, median of 7, 5 and 3 (others were at work on the PC):

| | `.furl` without | with | `.zip` without | with |
|---|---:|---:|---:|---:|
| 100 MB | 0.09 s | 0.16 s | 0.07 s | 0.14 s |
| 1 GB | 0.81 s | 1.51 s | 0.67 s | 1.34 s |
| 4 GB | 4.39 s | 8.77 s | 5.76 s | 7.99 s |

It is the time that the disk needs to write the archive, which it would need afterwards anyway. The counters of Windows show that nothing of 512 MB was on its way to the disk when they had been written, and all of it after the flush.
New archives do not wait. With the lowest disk priority, as programs have it that were started in the background, Windows writes everything through at once: there a flush takes no time, and measurements say nothing.

## The pace of the app

What the window's thread does for one step, in ms of the processor, on a quiet PC (the part `pace` of the self-test; the best of four runs): the mouse over a list 0.9, the wheel 1.1, a whole page
further 2.2, a letter in the search 1.4, a new size of the window 2.0, a frame of a running job 0.7. A monitor with 144 Hz leaves 6.9. With other programs at work it is two to three times as much.

- **The start** was the slow part: 119 ms from the start of the program to its window. 30 of them went into the helper for drag and drop, which loads libraries of Explorer and now waits until somebody drags something.
- **From a double click to the contents of an archive** (29 December), 25 starts each in turns, hidden from the screen, on a PC with other work: 129 ms before (107 at best), 47 now (38). Three things did that:
  - *The driver of the graphics card* takes 48 to 64 ms to load, more than all else together. Windows can draw on the processor as well (WARP), and that is ready after 11, sooner than the window. So the first picture comes from there, and the card takes over some 50 ms later. Of 777,600 dots,
    200 to 700 differ by more than 8 of 255, at the edges of round shapes.
  - *The first picture was an empty window.* The archive had been read long before, but only the second picture had it, and Windows takes one with each refresh of the screen. Now the window waits for the archive, 60 ms at most, and its first picture shows it.
  - *Windows says how large a window is when it shows it,* and the app drew the same picture once more for that.
- **What did not help there:** to load the driver as the very first thing saves 3 ms. `D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS` saves nothing.
- **When the device changes the last picture stands.** What Windows shows (DirectComposition) no longer belongs to the device. Before, the window was empty for a moment, which also happened when a driver had crashed.
- **Keeping the glyphs of a text** instead of drawing its layout anew: pictures the same to the pixel, 0.1 ms less for a frame, and 127 lines. Left out.
- **Texts that fit are shaped without regard to the room there is.** Otherwise each new width of the window or a column shapes them all again.

## The right-click menu of Windows 11 (29 December)

Windows 11 has two menus. The first one only takes entries from programs that are packages, and shows the others behind "Show more options". A package can lie beside an ordinary program ("sparse package"), but Windows wants it to be signed with
a certificate that the PC trusts. Furl has none.

**It works without one.** Windows 11 takes a package that nobody has signed if its publisher has a certain number in its name and an administrator adds it ([Microsoft's description](https://learn.microsoft.com/windows/msix/package/unsigned-package)).
Several people have written that this does not work together with a program that lies elsewhere. It does; the message that they quote (0x80073D2B) comes up when it is not an administrator who adds it. Tried in virtual machines with the evaluation images of Microsoft, without a
network, developer mode or any certificate. A script there clicked with the mouse in the real Explorer and read the menu as screen readers do:

| | 21H2 (22000.318) | 23H2 (22631.2428 and .7714) | 24H2 (26100.1742 and .10248) | 26H2 (26300.9457) | 26H2 (26300.10248) |
|---|---|---|---|---|---|
| files: entry, submenu, the app comes to the front | yes | yes | yes | yes | yes |
| folders | yes | only with its updates | only with its updates | yes | yes |
| an update while Explorer has the library | yes | yes | yes | yes | yes |
| gone after uninstalling, but for notes of Windows itself | yes | yes | yes | yes | yes |
| for somebody without administrator rights who is signed in meanwhile | | at once | | at once | |
| for somebody who signs in for the first time ever | | from the second time on, after a minute | | from the second time on | |

23H2 and 24H2 as they came out ask no package at all about a folder, not even Windows' own Terminal. If a file is selected with it the entry is there. 25H2 was not tried; it has the same updates as 24H2 and 26H2.

On Windows 10 (19045.2006) the installer brings nothing of all this, and the menu is as it was.

**What is not nice about it.** Microsoft calls it a way to try things out, and advises against giving programs to many people like that. If a later Windows refuses it, Furl has its entry behind "Show more options" as before, and says nothing.

**The menu gets another form.** With an update of October 2026 (KB5127936), which reaches one PC after the other, all that comes from packages is below "App extensions", and "Show more options" is gone unless somebody switches it on; only Shift and a right click lead to the old menu. So
the entry of Furl 1.5.6 is as good as gone there. Tried on 26300.10248 with this form switched on by hand: with the package Furl is below "App extensions", and in the menu itself once somebody has switched it on under "Customize menu". An update of Furl keeps that, and there is one entry in each menu.

What was found on the way:

- **It has to be added for everybody** (`StagePackageByUriAsync` and `ProvisionPackageForAllUsersAsync`, half a second). `Add-AppxPackage` does it for one user, and nobody else ever sees it.
- **Windows shows packages in both menus.** With the entry in the registry that made two in the old one. They ask differently: the old menu says that `GetState` must not take long, the new one that it may. So the library hides itself in the old one.
- **Other programs show the old menu as well,** and don't say that anything has to be quick (31 December). So file managers had "Furl" twice on Windows 11, from Furl 1.5.8 on. What tells is the site that an entry gets: the old menu gives itself, the new
  one passes on the site of that old menu, which is the window. Seen on 26300 in a process of our own, in which a class that writes everything down took the place of Furl's, and read in 23 builds of the new menu from 22000 to 28000 with Microsoft's public symbols.
  Then tried in a virtual machine with 26300.9457: asked as other programs do, 1.7.2 is there twice on a text, a folder, a zip and a `.furl` file, and the library that looks at the site is there once. In the real Explorer nothing changes. File dialogs of other programs
  have the old menu there, and it's Explorer's own, so Furl was in it once before as well.
- **What the library starts belongs to its package,** whichever flag `CreateProcess` gets. What such a program writes to AppData Windows may put into another folder that nobody else sees, and it ends with the package. So Explorer is asked to start the app, through the window
  that shows the menu. Asking the desktop instead started it as well, but behind the other windows.
- **Explorer names only the first 16 files** when it asks what to show, and all of them when a command is pressed. The first library believed it: 16 archives and a text behind them had "Unfurl here" for all, and so had 101 archives, each of which would have got a window. Now it asks the
  window from 16 on. With 5,000 archives the menu is there as quickly as with one.
- **Two entries with more than 15 files:** if the program of these files does not take so many, Windows takes another entry for the double click, and that was the one of all files (`*`). The new menu had it on top, where it opened nothing. Furl 1.5.6 has that. `NeverDefault` in the registry forbids
  it. For archives it is only written where the package is, because the old menu then only has the commands that make an archive of them. 24H2 as it came out does not care about `NeverDefault` and still shows the empty one. With its updates, and on 26H2, there is one entry for 20 files of every kind.
- **The version of the package is not that of Furl.** On 21H2 the entry was gone after an update of the package until the next sign-in. So the package stays the same as long as nothing changes in it.
- **Windows waited 41 seconds for the library to be let go** when the package was removed. If the process that has it is ended first, it takes one.
- **The picture of the package** is looked for beside the program, not in the package. It is only to be seen in the settings of Windows.
- 5,000 files became one archive with 5,000 right files in it, and its window was there after a quarter of a second. Explorer hands them all over at once, not one by one as in the old menu.
- **Once, in some 180 commands,** a window of Explorer did not open a menu any more after a command of Furl, and did not close either; other windows did. That was on 26300.9457 in a machine that was very busy, with an update of Furl a few seconds later. It never came again, neither with
  the same steps nor with full load or updates at the same time, and nobody knows whether Furl had to do with it.

What it costs: `FurlMenu.dll` has 259 KB, 40 of them its own and the others the runtime of Rust and C; the package has 3 KB. While a menu is open a process of Windows with 2 MB has the library, and ends five seconds later (on 21H2 after minutes).
With the entry the menu is there one frame later at most (96 to 112 ms instead of 79 to 96), and complete 40 to 100 ms later (0.36 to 0.50 s instead of 0.32 to 0.40): medians on 26300.10248 with 1, 111 and 1,000 files, with and without it in turns.

Other ways, none of them tried: *SignPath Foundation* signs open source for nothing, but wants builds that others can check, and what comes with a program has to be free as well (`7z.dll` has the restriction of unRAR). *Azure Artifact Signing* costs $10 a month and takes
persons only from the USA and Canada. *Certum* has a certificate for open source from 69 euros a year. In the *Microsoft Store* Microsoft signs. A certificate of our own that people's PCs would have to trust is out of the question.

## The graphics card

At `-3` more than half of the time that it takes to unpack text goes into undoing block sorts of 16 MB, and that is waiting for memory. A graphics card waits for thousands of places at a time. All of this with a Radeon RX 9070 XT beside a
Ryzen 9 5950X and 1.07 GB of text: 53 blocks with 803 MB of symbols.

- **What there is to gain.** Had undoing the sort no price but the two copies to the card and back, 1.69 s would become 0.79, with the files written 1.91 would become 0.90.
- **More starting points** were the idea to begin with. A block has 256, and the card needs thousands at a time to be quick. 1,024 of them make the archive 0.11% larger, 4,096 0.54%, at the level that is there for size. The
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
  comes after the other if there are more than the caches take at once: 6% less time (15 and 7 pairs), 13 to 21% at best. Few or small blocks keep the old order, which is better for them.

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

### ARM64 (27 December)

The engine consists of kernels for AVX2: 45 files with 270 different instructions. Written anew for another processor, each of them would have been one more place for mistakes, and one more that has to make the same archive. Instead there is one layer below them (`base/simd`) in which the same names stand for
code of our own.

- **What an instruction does** is written down number by number once, for any processor (`lanes`), and once more in the instructions of ARM64 (`neon`). Those with 32 bytes are two with 16. On x86-64 a test compares every one with that of the processor, 3,000 times with numbers at the edges, and on ARM64 the two with each other.
- **All 401 tests pass on x86-64 with that layer** (feature `portable`), with old archives, damaged ones and the frozen files, but take 15 minutes instead of two.
- **Threads.** ARM64 may change the order in which others see what a thread has written; x86-64 hardly does. So every place was read where one hands something to another. All of them say so (`Release`, `Acquire`, a lock).
- **By hand:** where a program begins, how it goes on after a disk has failed under a mapped file (2,000 times, with all registers as before), SHA-256, and pages that can have 64 KB.
- **Without a compiler for C and without any Linux,** as for x86-64: the stand-ins for glibc are the same list, with the version 2.17 for all, because glibc knows ARM64 since then.

On an ARM64 server (Neoverse N1, 3 GHz, Ubuntu, one core) 80 files with 42.8 MB came out right at all levels, whoever had packed them. The archives of both are the same but for time and number. So did 24 archives of released versions.

| ms, one thread | pack: ARM64 | Ryzen 9 5950X | unpack: ARM64 | Ryzen 9 5950X |
|---|---:|---:|---:|---:|
| `-1` | 1,118 | 441 | 488 | 232 |
| `-2` | 2,488 | 998 | 1,125 | 460 |
| `-3` | 3,324 | 1,313 | 1,171 | 491 |
| `-4` | 10,641 | 3,817 | 3,762 | 1,596 |

**Pages of 2 MB** (`MADV_HUGEPAGE`), which Furl asks for on Linux, are another matter than [those of 64 KB on Windows](#what-the-system-takes-27-december): on that server, which had been running for a while, 256 MB of new memory took 7.5 ms with them and 102 without.

Never tried: several cores, other systems for ARM64 than Linux, and processors of another make.


### CPUs without AVX2 (29 December)

Older CPUs don't have it, and neither do many budget CPUs sold with Windows 11. For these we build all of Furl a second time, on the same layer that ARM64 uses, with a third set of instructions below it (`sse`: 16 bytes at a time). Archives are identical.

- **Requirements:** SSE4.2 and POPCNT (Intel since 2009, AMD since 2011). Windows 11 hasn't started without them since 24H2. A third build with AVX, for the first CPUs that have it, would pack 2–4% faster, extract at the same speed (within 2%) and handle sound 8–10% faster. Not worth it.
- **Cost:** the same PC (Ryzen 9 5950X, 16 threads) with both builds; the median of silesia.tar, py, x64 and media, seven runs each, in the night of 30 December. Nobody has measured on an old CPU yet.

| extra time, wall / CPU | `-1` | `-2` | `-3` | `-4` |
|---|---:|---:|---:|---:|
| pack | 10% / 24% | 14% / 16% | 13% / 16% | 22% / 21% |
| extract | 8% / 6% | 12% / 17% | 10% / 11% | 22% / 22% |

- **One library for both programs** (`FurlNoAVX2.dll`, 9 MB) adds 1.7 MB to the installer and 3.8 MB to the ZIP. Two libraries would have added 2.1 and 6.2 MB. Loading every Windows library that only the app needs took 5 ms, so they now load on demand, and starting through the library costs 0.5 ms. All in all, the installer is now 9.2 MB instead of 7.0, and the ZIP 13.6 MB instead of 8.7.
- **`Furl.sfx` has no other files next to it,** and a self-extracting archive can end up on any PC. Putting both builds into it would make every archive about 2 MB larger. Built without AVX2 only and optimised for size, as before, it extracted up to 37% slower. With the engine optimised for speed (level 2), it's
  276 KB larger (2.46 instead of 2.19 MB) and about as fast as before on new CPUs: -2% to +13% at `-1` to `-3`, -8% to +4% at `-4`. Level 3 adds another 80 KB and gains nothing.
- **On Linux** we ship a second program that replaces the first one (`execve`), so the package is 5.8 MB instead of 2.7. A library would have been possible, but it's more work for no visible difference.
- **On a CPU without AVX2:** in QEMU 10, emulating an Intel Nehalem from 2008, the Linux version makes the same archives as the regular one at all four levels, byte for byte, and each opens the other's. Installing, using, updating and removing Furl also works on Windows 10 in a virtual PC with that CPU (QEMU with KVM). On a Penryn or Phenom II, which have no SSE4.2, it says so and exits.
- **The installer works on these CPUs too,** but not on a Windows with AVX turned off (`xsavedisable`): Inno Setup's programs, or rather Delphi's memory copy in them, use AVX when the CPU has it (CPUID leaf 1, ECX bit 28) and never ask whether Windows allows it.
- **What the instruction check found** (`tools/no_avx2.py`): one `vzeroupper` in the handwritten code for failing disks on Linux. No test on a new CPU could have caught it. On an old one, Furl would have crashed at the moment the disk failed.
