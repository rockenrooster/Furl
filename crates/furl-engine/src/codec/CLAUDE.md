# The codecs

They know nothing about archives. Encoder and decoder of the adaptive ones share one kernel over a trait with two sides (`Io`, in `exe` `Port`), or at least their models, so
that they cannot drift apart. `cdf.rs` holds the shared models, mixing and the rANS coder. The rules of [the engine](../../CLAUDE.md) go for them as well.

| | for |
|---|---|
| `quick` | everything at `-1`: LZ77 with static Huffman codes |
| `lz` | programs, small text, whatever is full of repeats |
| `text`, `bwt`, `runs` | text: a dictionary of words, the block sort, and the coder behind it |
| `weighed` | another coder behind the block sort, at `-4`: eight opinions for every bit |
| `mix` | text at `-4`: twelve contexts foretell every byte |
| `foretell` | programs and tables at `-4`, bit by bit |
| `contexts`, `segments` | what these three have in common: what contexts remember, and the stream |
| `samples` | sound, pictures and measurements without compression |
| `columns` | tables of numbers, and the unit that is hidden in floating point numbers |
| `exe` | takes the operands of instructions out of programs for x86, and tables out of those for Windows |
| `targets` | programs for ARM64: calls say whom they call, not how far away that is |
| `jpeg` | photographs, at `-3` |
| `zpaq`, `zstd` | nothing in Furl's own archives: they unpack what is in those of ZPAQ |
| `replay`, `deflate` | streams of DEFLATE in files, pictures of GIF files, and bytes that stand there as letters, which are opened and made again |

## What must never change

Archives of every released version have to open for ever, so what a released decoder expects of its data stays. `released_archives` in `tests/archives.rs` tries some of
each version, and the `frozen_*` tests in `tests/codecs` some data of each codec. If one of them fails, the change is wrong.

- **Whoever changes what a codec expects** does that for the latest `Vintage` (`archive/index.rs`) alone: every group says with which one it was made. The
  present one, 2, is out with Furl 1.6.0, so the next change needs another, and version 6 of the format.
- **`exe`** is frozen: old side streams must decode to the same bytes (`frozen-main.bin`, `frozen-side.bin`, and `frozen-jumps.bin`, which tells sooner). Its detection may change.
- **`replay`:** notes only make sense together with exactly the guesses of `foresight.rs`. Never change what a manner in `MANNERS` does, nor their order (`frozen_notes`). New
  ones come at the end.
- **`samples/learn.rs`** adds up and solves in a fixed order. To add the same numbers in another one gives other weights, and nothing that was packed before can be
  read any more (`frozen_samples`). Any change to the constants there needs a new `Vintage` once a version with them is released.

## How they work, where that is not obvious

**`replay`.** `foresight.rs` does what the packer would have done (`MANNERS`: zlib, zlib-ng, .NET, ...), and the notes only say where that was wrong. For files of
made-up packers in tests there are `Kind::Packed`, `Packer` and `Wrap`, for PNG pictures `Drawing`. `gif.rs` does the same for the LZW of GIF files, where hardly anything can differ;
its notes begin with 255 instead of a manner, and its made-up packer is `GifPacker`. `letters.rs` turns base64 and hexadecimal numbers into bytes and back; its notes begin with 254 and have those of all streams in there inside. What only looks like such letters shows by where they come again
(`comes_again_in_groups`). `Typist` sets bytes in letters for tests, `any_mail` makes e-mails of them.

**`jpeg`.** `jpeg::find` cuts a scan into parts of some rows that can be made again by themselves; each is a piece of the lane for photos. `jpeg::encode` makes every part
again while it codes it, and compares: a block that does not come out the same is stored as it is. `bits.rs` reads and writes the code, `head.rs` has the tables, `scans.rs`
pictures that come in several scans (progressive ones), `model.rs` the kernel. Pictures for tests come from `furl_tests::Camera`.
- A photo is taken only if it can be written in one way: what `Reading` and `BitReader` accept has to be what `Writing` and `BitWriter` make of it. Whoever teaches one of
  them something teaches the other.

**`samples`.** What the head of a WAV, AIFF, CAF, AU or W64 file or of a SoundFont says is taken as it is (`archive/sounds.rs`); all other data is looked at by `guess.rs`. Samples of three and four
bytes and floats become numbers of 24 bits with some noise below (`wide.rs`); `Shape::settle` finds out how, and has to see all that is coded with a shape.
`learn.rs` works out by least squares what foretells a sound best.

**`lz`.** The models of the latest `Vintage` count how much they have seen, in lane 0 (`Rates`), and learn accordingly; `models::before` has what older blocks need. `keep()` leaves lane 0 out where borders are read. `far.rs` searches the whole stream, a long one in several passes (`MOST_SAMPLES`) that find the same as one.

`encode_twice` goes through a block twice: what the first go has learned about prices, and what every byte would cost as a literal at its place (`price_all`), is what the search of the second one begins with. That is only worth it for a few megabytes: in large
blocks the prices are right soon enough.

**`mix`.** `model.rs` is written once for both directions, by whole numbers alone. What a table remembers may be older than it could be: both directions look things up a byte early, so the order of looking and learning is part of the format. `costs()` says how long a text is going to take.

**`foretell`.** Like `mix`, but only what is likely is asked for, and all other bytes are decided bit by bit, with rows of logarithms and sets of weights. A block lies in the stream of LZ blocks, where other threads write before it and behind it: it may
not look there. How large its tables are follows from the number and the size of blocks (`size_for`), as all that work at the same time should find room in the caches.

**`weighed`.** Does what `runs` does, for the same parts of a block. Rows of logarithms as in `foretell`, but each of them counts what it has seen and learns the less the more that is (`MOST`, `STEPS`). The letter of the last run cannot come again, so its last bit is not coded where only
that letter would be left. A run may have more symbols than bytes, and many between two looks at the end of the input: `ROOM` and `UNSEEN` say how many.

**`contexts`.** `Contexts::new` says of which bytes of a state each context is made. A line of the cache is known a byte before it is needed, so what goes into `State::vec` must not depend on the last byte.

**`columns`.** `mod.rs` codes, `plan.rs` finds out what a table consists of. Nothing depends on what `plan.rs` says but the size, so it may change at any time; it runs the real models with an `Io` that only adds up what everything would cost (`Price`). `Unit::value()` is part of the format: only IEEE operations. What does
not fit goes out bit by bit, so any layout is right for any data.

**`zpaq`.** Every block says in its head how its model is put together, and brings programs along: one finds the contexts, another one undoes what was done to the data before the model saw them. `machine.rs` runs them, without ever making machine code of them.
- They are hostile. Both memories are a `Ring`, in which every address counts modulo the size, so nothing has to be compared. A program may never end: every jump back counts how far, and asks now and then whether somebody has cancelled. There is no limit for the time, as nobody knows
  what a valid program needs.
- Instructions that often follow each other are one step (`TOGETHER`), under numbers that no instruction has. Whoever adds some sees in `several_at_once` whether they do the same as one by one. Programs with tens of thousands of instructions still take 20 to 50 times as long as in zpaq, which makes machine code of them:
  the one that zpaqfranz writes for `-jpg` needs minutes for a few megabytes.
- `model.rs` learns one bit and foretells the next one in a single pass over the parts, as each of them has everything at hand then. It has to give the very numbers of the specification, to the bit. The checksums in `tests/others/models.zpaq` and `tests/others/programs.zpaq` tell.
- `known.rs` does itself what the usual programs do, 5 to 50 times as quickly. It knows them by the checksum of all of their code. If it cannot say for certain that it does the same, as with damaged data, it says `false` before anything has been put out, and the program runs.
  `shortcuts_do_what_programs_do` and the fuzzer's stage `codecs` compare both. A new program is added there together with a sample that has it.
- `pack.rs` packs with any model. So far that is only for tests.

## After a change

`python tools/lab.py sizes --tests runs,lz2,...` shows within seconds what every set of data gains or loses, to the byte, and `tools/pairs.py` compares the speed of two
builds to half a percent, see [docs/DEVELOPMENT.md](../../../../docs/DEVELOPMENT.md).
