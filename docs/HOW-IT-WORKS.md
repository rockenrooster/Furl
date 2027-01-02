# How Furl works

Furl packs files and folders into a single file, an **archive**, and gets them out again. This page explains why the archive is small, why it doesn't take long, how Furl makes sure nothing gets lost, and what all of that costs.

Every part starts with a simple explanation. Open *In more detail* if you want to know more. If you skip it, you still get the whole picture. Just one question? [Is anything lost?](#is-anything-lost) · [Where is the catch?](#where-is-the-catch) · [How can I check it myself?](#check-it-yourself)

## In short

Most files say the same things many times over. Furl finds what repeats, anywhere in the archive, and stores it once. For the rest it picks a method that suits the data: one for text, others for programs, sound and photos. It opens files that are already compressed, such as ZIP files, compresses their contents better, and later rebuilds the original files exactly. All CPU cores work at the same time, so it doesn't take long.

Nothing is left out to save space: what you extract is what you packed, and Furl checks that every time. The price is mostly memory. Furl needs much more of it than simpler programs.

## From a folder to an archive

```mermaid
%%{init: {"flowchart": {"nodeSpacing": 20, "rankSpacing": 30}}}%%
flowchart TD
    files["Files and folders"] --> sort["Sort by type"]
    sort --> unwrap["Open what's<br/>already compressed"]
    unwrap --> once["Store repeats once"]
    once --> look["Look, then choose"]
    look --> text["Text"]
    look --> code["Programs"]
    look --> sound["Sound,<br/>pictures"]
    look --> full["Hardly<br/>shrinks"]
    text --> blocks["Compress in blocks"]
    code --> blocks
    sound --> blocks
    full --> blocks
    blocks --> check["Check"]
    check --> archive["Archive"]
```

1. **Sort.** Files of the same type go next to each other. The more alike two neighbors are, the less space they need together.
2. **Open what's already compressed.** A ZIP file, a Word document or a PNG image hardly gets any smaller as it is. So Furl takes out what's inside and continues with that.
3. **Store repeats once.** Maybe the same photo is in two folders, or an old version of a program is next to the new one. Furl stores what they share only once and leaves a short note in the other place: same as over there. It doesn't matter how far apart they are.
4. **Look, then choose.** Furl looks at the data itself, not at the file name. If it isn't clear which method is best, Furl tries several on a small **sample** and picks the winner.
5. **Compress in blocks.** The work is split into **blocks** that all CPU cores share. (A **core** is a part of the CPU that works on its own. Many CPUs have 4 to 16.) The archive comes out the same, whether one core made it or sixteen.
6. **Check.** Every block and every file gets a **checksum**, a number calculated from all of its bytes. (A **byte** is the basic unit of a file. In plain English text, it's one letter.) If a byte changes later, the number no longer matches. At the end, Furl reads the archive's table of contents again, and only then gives the archive its final name.

<details>
<summary><b>In more detail</b></summary>

- **Sort.** Furl sorts files by extension, then by folder and name. Their contents form one long stream, which Furl cuts into groups of up to 256 MB. While it packs one group, it's already reading the next.
- **Repeats.** Within a group, Furl looks at about one position in 64. The bytes themselves decide which ones, so identical contents are checked in identical places. Repeats of 512 bytes or more that are too far apart for the methods below are taken out here. If an archive needs several groups, Furl cuts everything into pieces of about 1 KB instead, again at places that depend only on the contents, and remembers a 128-bit fingerprint of each. That way it recognizes what came gigabytes earlier without keeping it in memory. It's practically impossible for two different pieces to have the same fingerprint, and the file's checksum would reveal it. A copy always points to the first place with the same contents, so extracting a single file never means following a chain of copies.
- **Look.** Every 64 KB gets a first look: how often does each of the 256 possible bytes occur? Text uses only a few of them. In compressed data, all are about equally common. Furl recognizes programs by their headers and instructions. If there's a lot of data, Fast and Balanced only look at an eighth of it.
- **Choose.** A sample is 64 to 128 KB. For text at Maximum, it comes from 16 places. Furl compresses it in two or three ways, and the smallest result wins. If two are close, Maximum tries again with 512 KB. Data that gets less than 2% smaller is stored as it is or takes the fastest way. Up to 2 MB of text don't need a sample: from Balanced up, Furl compresses all of it in every way at the same time and keeps the smallest.
- **Blocks.** They hold about 1 MB at Fast, 1 to 8 MB at Balanced and up to 16 MB at Maximum. Larger blocks make smaller archives. Smaller ones give more cores something to do.
- **The same archive every time.** No decision depends on how many cores there are or how fast they are. Tests pack the same files with 1, 2, 5, 32 and 100 threads and compare the results.

In the source: [`writer.rs`](../crates/furl-engine/src/archive/writer.rs), [`earlier.rs`](../crates/furl-engine/src/archive/earlier.rs), [`repeats.rs`](../crates/furl-engine/src/archive/repeats.rs), [`classify.rs`](../crates/furl-engine/src/archive/classify.rs).

</details>

## Compression levels

You choose how much time Furl may take.

| | Fast (`-1`) | Balanced (`-2`) | Maximum (`-3`) | Ultra (`-4`) |
|---|---|---|---|---|
| Good for | when time matters most | almost everything, the default | what you keep or send | the smallest archive, however long it takes |
| How it works | one quick search for repeats | sorts text, searches the rest quickly | searches longer, uses larger blocks, tries several methods | also predicts text letter by letter and programs bit by bit |
| Already compressed files | stay as they are | opened where it pays off | opened wherever possible | opened wherever possible |
| JPEG photos | hardly smaller | hardly smaller | about a fifth smaller | about a fifth smaller |
| Extracting | fastest | fast | fast | up to eight times as long as Maximum |

<!-- evidence: how-levels -->
| | Fast (`-1`) | Balanced (`-2`) | Maximum (`-3`) | Ultra (`-4`) | zstd | 7-Zip Ultra |
|---|---:|---:|---:|---:|---:|---:|
| 101 MB of source code | 22.0 MB in 0.15 s | 17.9 MB in 0.55 s | 17.1 MB in 0.85 s | 15.0 MB in 1.95 s | 26.5 MB in 0.47 s | 20.0 MB in 18.4 s |
| A folder of 5.9 GB | 1,203 MB in 3.42 s | 782 MB in 12.2 s | 763 MB in 21.4 s | 734 MB in 56.7 s | 1,680 MB in 7.94 s | 947 MB in 260 s |

Measured with Furl 1.7.0 on a PC with 12 cores. zstd runs at its default, which is made for speed. 7-Zip Ultra is the strongest setting of 7-Zip (`-mx9`). [BENCHMARKS.md](BENCHMARKS.md) has all the numbers.
<!-- end -->

**Ultra** is experimental, and the app only offers it after you turn it on in the settings. It makes source code another tenth smaller than Maximum, programs 5 to 9%, and large texts in a natural language, such as a copy of Wikipedia, 2%.

With thousands of small files, most of the time goes into opening them. Balanced uses that time to compress them almost as thoroughly as Maximum. It does the same with up to 8 MB of files, because nobody notices the extra 0.05 seconds or so.

<details>
<summary><b>In more detail</b></summary>

- **Fast** replaces common words, separates the numbers in programs and predicts sound, just like the other levels (see below). Everything else goes through one quick search, in blocks of about 1 MB that don't depend on each other.
- **Balanced** usually makes each block in one go, from reading to the finished result, so everything stays in a core's fast memory. It sorts text in blocks of 2 MB, or 8 MB if most of it was written for people to read. Several cores share such a large block, and the archive gets 6 to 8% smaller. Balanced takes a more thorough way, with longer searches and 8 MB blocks for all text, in four cases: up to 8 MB of files in total, folders of small files (48 KB or less on average), folders of more than about 300 MB whose files average 2 MB or less, and usually text if there's no more than 64 MB of it.
- **Maximum** tries both ways for every piece of text: sorting in blocks of up to 16 MB, and searching for repeats. It searches the whole group for them. It also has a method for photos.
- **Ultra** tries a third way for text, and a second one for programs and other data that isn't text: predicting what comes next (see below). It also stores sorted text more carefully. Small samples often say the wrong thing about large texts, so Ultra compresses these the way Maximum does as well, and keeps what's really smaller. Everything else is the same as with Maximum.
- `-0` only puts files together and adds checksums.

The archive records how each block was made, so nobody needs to know the level to extract it.

In the source: [`direct.rs`](../crates/furl-engine/src/archive/direct.rs), [`thorough.rs`](../crates/furl-engine/src/archive/thorough.rs), [`group.rs`](../crates/furl-engine/src/archive/group.rs).

</details>

## The methods

**Info** in the app and `furl i photos.furl` show how much of an archive used which method.

### Short repeats

In "the cat sat on the mat, the cat sat on the hat", the second "the cat sat on the" doesn't have to be written out. A note is enough: go back 24 letters and copy 18. ZIP, 7z and zstd do the same. Fast packs almost everything this way. The other levels use it for programs and other data full of repeats.

<details>
<summary><b>In more detail</b></summary>

This is LZ77, a method from 1977. Programs that use it differ in how far back they look, how long they search and how briefly they write down the notes.

- **Fast** writes the notes with Huffman codes, which give common things short codes.
- **Balanced and above** estimate before every symbol how likely each possible one is, and spend few bits on what was expected. The estimates come from several models that keep learning and are mixed. The coder is range ANS. A model has 16 probabilities, which fit into one CPU register, so all of them can be compared or changed in a single step.
- **Maximum**, and Balanced on its thorough way, don't simply take the longest repeat at each place. They look for the cheapest way through the whole block. What each step costs only shows along the way, so with up to 8 MB of data, Maximum goes through each block twice and starts the second time with the costs from the first. An index of the whole group lets a block refer to everything before it. Blocks are still unpacked side by side: each one restores what it can by itself, and what refers to earlier blocks is filled in at the end.

In the source: [`codec/quick`](../crates/furl-engine/src/codec/quick), [`codec/lz`](../crates/furl-engine/src/codec/lz).

</details>

### Text

First, common words get short codes. A word like "because" then takes one or two bytes instead of seven.

Then Furl rearranges the letters so that identical ones end up side by side. Take all places in an English text where "he" and a space come next. The letter before is almost always a "t", as in "the". So if you sort all places in a text by what comes next, and write down the letter before each of them, you get long rows of identical letters. Instead of "ttttttttTttttt", it's enough to note: 8 times t, once T, 5 times t. The surprising part is that the original order can be worked out from the new one, exactly.

<details>
<summary><b>In more detail</b></summary>

- **Words.** Every group has its own word list, made from its contents. The most common words get one byte, the others two. UTF-16 text, which many Windows programs write, is turned into UTF-8 first.
- **Sorting.** This is the Burrows-Wheeler transform from 1994, known from bzip2. Long repeats are taken out first. The result is written down as runs: which letter, and how many of it. Both are predicted from what came just before.
- **Sorting or searching?** Repetitive source code and files made by programs often get smaller with the search for repeats. Maximum, and Balanced on its thorough way, try both on a sample of every piece. They also count what it costs to switch from one to the other. If the short codes for words hardly help, as in tables of numbers, Furl also tries it without them.
- **Prediction.** At Ultra, most source code and most files with a fixed structure, such as JSON and XML, go a third way. For every letter, Furl looks at twelve things: the last two, three, four and five letters, the word so far, the word before, what's in the line above, and so on. Each remembers what came after it last time. What they agree on is right for three letters out of four, and then there's almost nothing to write down. That makes such files 10 to 25% smaller than the other two ways. But extracting them means doing all of this again, so it takes up to three times as long. Furl only does it if it saves at least 3 to 5%.
- **Tables.** Data that isn't text but full of short patterns is sorted too, back to front, because what comes before a number says more about it than what follows.
- **More careful coding after sorting.** At Ultra, eight models have a say in every bit of the sorted text. That saves another 2 to 6% for about six times the work.

In the source: [`codec/text`](../crates/furl-engine/src/codec/text), [`codec/bwt`](../crates/furl-engine/src/codec/bwt), [`runs.rs`](../crates/furl-engine/src/codec/runs.rs), [`weighed.rs`](../crates/furl-engine/src/codec/weighed.rs), [`codec/mix`](../crates/furl-engine/src/codec/mix).

</details>

### Programs

Programs are full of instructions like "continue 5,312 bytes further ahead". The instruction is the same every time, but the number keeps changing, and that breaks up the repeats. Furl separates the two: the instructions go one way, the numbers another. Each of them alone is much easier to compress.

<details>
<summary><b>In more detail</b></summary>

- **Separating** works for 32-bit and 64-bit programs for Intel and AMD CPUs, even inside other files. Furl goes through the machine code instruction by instruction. The instructions stay where they are. Jump targets, addresses and constants go through small models that know which instruction they belong to. The tables that Windows programs contain about themselves get models of their own.
- **Programs for ARM64** (phones, newer Macs, some PCs) need less: all instructions have the same length there, and two of them say how far away something is. Furl writes down where it is instead, so that all calls of a function look alike. That saves 5 to 6% of the code. Programs for other CPUs, .NET and Java are compressed like other data.
- **Prediction.** At Ultra, programs and most other data that isn't text don't go through the search for repeats. Furl predicts them bit by bit instead. Fifteen models say which byte comes next: what came after the same two, three or four bytes before, what's in the same place of the previous record, and so on. Half of all bytes are the expected ones, and a single answer settles them. For the others, eight more tables help with each bit. That saves 5 to 9% for large programs, 10 to 20% for Java classes and Android programs, and a third for small databases. It takes many times as long, also when extracting, so blocks that would get less than 1% smaller go the other way.

In the source: [`codec/exe`](../crates/furl-engine/src/codec/exe), [`codec/targets.rs`](../crates/furl-engine/src/codec/targets.rs), [`codec/foretell`](../crates/furl-engine/src/codec/foretell).

</details>

### Sound and uncompressed pictures

A recording is a long row of numbers, and each one is close to the ones before it. So Furl predicts the next number and only stores the difference. After 1000, 1004 and 1008, Furl predicts 1012. If the next number is 1013, it only needs to store a 1. That works for sound files such as WAV, AIFF and CAF, for uncompressed pictures such as BMP files, and for many measurements.

<details>
<summary><b>In more detail</b></summary>

WAV, AIFF, CAF, AU and W64 files and SoundFonts say how their numbers are stored: with 8 to 32 bits, as integers or floating-point numbers, in up to eight channels. In other data, Furl looks for such patterns. For sound, it works out again after every 256 numbers how to predict a number best from the 24 before it (least squares). A second, small filter corrects the rest as it goes along (LMS). Pictures only use the second one, which looks at the pixels to the left and above. The errors go through models that know how large the errors nearby were.

In the source: [`sounds.rs`](../crates/furl-engine/src/archive/sounds.rs), [`codec/samples`](../crates/furl-engine/src/codec/samples).

</details>

### Tables of numbers

GPS tracks, price lists and instrument readings are long tables. Every row looks like the one before, but the numbers hardly ever repeat. So Furl goes through them column by column. The next position on a walk is close to the last one, and the next timestamp comes a second later. Furl only has to write down how much a number is off.

Many of these numbers look more precise than they are. Someone measures 48.1371 degrees, the program stores it with sixteen digits, and the last ones look like noise. Furl figures out that all numbers in a column are multiples of 0.0001 and only stores how many times that is.

<details>
<summary><b>In more detail</b></summary>

- **Records.** In a table, a byte is most likely to be the same one row further down. That reveals how long a row is, without knowing the file type. Then Furl works out what every number of 1, 2, 4 and 8 bytes that could start at any position would cost, as an integer or a floating-point number, and takes the cheapest way through a row.
- **The unit** of a column shows in the smallest differences between its values, because they are multiples of it. Often it's 1/10, 1/100 or 1/1,000. If someone has converted the numbers, say from degrees to radians, it's an odd number, but there still is one.
- What doesn't fit, such as a value for "nothing measured", is stored as it is. Every number comes out with exactly the same bits.
- This makes a GPS track about 60% smaller than the search for repeats does, and prices with two decimals about 50%. All levels do it, but only if a sample shows that it pays off.

In the source: [`codec/columns`](../crates/furl-engine/src/codec/columns).

</details>

### Photos

A JPEG photo is already compressed, and the camera has left out fine detail to make it small. Furl doesn't touch the picture. It only undoes the last step of JPEG, a simple code that loses nothing, and writes down the same numbers in a better way. When you extract the photo, Furl makes the same JPEG file again, bit for bit. That saves about a fifth. Because it takes time, only Maximum and Ultra do it.

<details>
<summary><b>In more detail</b></summary>

A JPEG file describes squares of 8 x 8 pixels with 64 numbers each, and writes these numbers down with a Huffman code. Furl undoes only that code. Then it predicts the numbers of every square from the ones to the left and above. It also finds photos inside other files. If a photo is almost the same as an earlier one, Furl treats it as a repeat, because that saves more. The idea is known from the program Lepton. The code is Furl's own.

While Furl packs a photo, it rebuilds the file and compares the two. If a single bit is different, it stores the original bytes.

Screenshots are another matter. Where they show areas of one color or pattern, the compressed bytes repeat themselves, and the search for repeats can do better than this method. Furl compares both ways on samples, also for all such pictures in a file together, and takes the better one. Old Word files full of screenshots get a fifth smaller at Maximum that way.

In the source: [`photos.rs`](../crates/furl-engine/src/archive/photos.rs), [`codec/jpeg`](../crates/furl-engine/src/codec/jpeg).

</details>

### Files that are already compressed

In a ZIP file nothing repeats any more, because it's already compressed. So Furl decompresses the data inside and compresses it with its own methods. When you extract the archive, Furl rebuilds the original file, byte for byte. This works for everything that is a ZIP file inside (DOCX, XLSX, JAR, APK), and for GZIP, PNG, GIF and PDF. If the same contents are also in the archive on their own, such a file takes almost no extra space.

It also works for files that are written as letters inside other files: email attachments, pictures in web pages or SVG drawings, certificates. These letters (base64) take a third more space than the data they stand for, and they hide what it is. Furl turns them back into data, and opens what's compressed in there too.

The hard part is getting back exactly the same file, because there are many ways to compress the same contents. But almost all of these files were made by a few well-known programs. Furl does what they would have done, and keeps a short note wherever the original differs.

<details>
<summary><b>In more detail</b></summary>

**DEFLATE.** Most of these files contain data in this format, and almost all programs that write it use zlib or one of its descendants. Furl knows 69 combinations of program and settings. It tries which one fits, and notes where the file does something else. For most files, the notes take a thousandth of the compressed size or less. Then Furl makes the compressed bytes again and compares them. If they differ, or if the notes take more than a third of the compressed size, the original stays as it is. That happens with programs that try many ways to find the smallest result, such as Zopfli and 7-Zip. If there's something else between the parts of the compressed data, as in backups of PostgreSQL databases, a sample decides. The idea is known from precomp and preflate. The code is Furl's own, but it follows zlib and its descendants step by step, as [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) explains.

**GIF** files use an older format, LZW. It leaves a program hardly any choice, so Furl only has to find out when the program started a new table. The pixels alone get a quarter to a third smaller than the file.

**Base64 and hex.** In base64, every letter stands for six bits, in hexadecimal numbers for four. Furl looks for long lines of nothing else. It notes how long they are and what's between them, which takes about ten bytes for an email attachment. Words without spaces between them look much the same, but they can repeat at any distance. In base64, repeated data only gives the same letters after a multiple of four.

**PNG** images go through a filter, line by line, before they are compressed. Maximum undoes that too where it helps, and applies it again when you extract the image. Balanced does the same if there are no more than 8 MB of files in total.

**How much Furl opens.** Redoing another program's work takes a long time, also when extracting. That's why Balanced only opens the files where it gains the most, up to 16 MB of contents plus an eighth of the size of all files. It also tries only a few of the programs that could have compressed a file, unless there are no more than 8 MB of files in total. Maximum opens everything it can.

<!-- evidence: how-packed -->
For example, Balanced packs 260 MB of software packages into 220 MB in 0.50 s, and Maximum into 109 MB in 5.58 s. 7-Zip Ultra gets to 228 MB in 19.8 s.
<!-- end -->

In the source: [`opened.rs`](../crates/furl-engine/src/archive/opened.rs), [`codec/replay`](../crates/furl-engine/src/codec/replay).

</details>

### What stays as it is

MP3 files, videos, RAR and 7z archives and encrypted files hardly get any smaller, whether with Furl, 7-Zip or zstd. Furl notices that from a sample and doesn't waste time on them.

## Extracting

Everything runs backwards. All cores unpack blocks, repeats are copied to where they belong, and ZIP files and photos are rebuilt. If you only want one file, Furl only reads the blocks that this file needs.

<details>
<summary><b>In more detail</b></summary>

- The longest tasks come first, so that all cores finish at about the same time. Files that were already compressed come last, because their contents have to be ready first.
- Putting sorted text back in order means jumping around in memory. For text at Maximum, that's more than half of the work. From about a gigabyte of such text, Furl on Windows lets the graphics card do it, if the card has its own memory and a driver for Vulkan 1.3. Furl checks every block from the card, and if one is wrong, the CPU does it again. `--no-card` turns this off.

In the source: [`read.rs`](../crates/furl-engine/src/archive/read.rs), [`decode.rs`](../crates/furl-engine/src/archive/decode.rs).

</details>

## Is anything lost?

No. Furl is lossless: every file comes out byte for byte as it went in, photos and audio included. The date of the last change and basic attributes are kept too. Creation dates, owners and access control lists aren't, see [Limits](GUIDE.md#limits), except in images of whole drives, which have everything. Furl protects the contents in two ways:

- **Checksums.** Every block is checked before it's unpacked, and every file once it's complete. If a checksum doesn't match, Furl tells you and doesn't keep the file.
- **A trial run while packing.** Photos and files that were already compressed have to be rebuilt when you extract them. Furl does that once while packing and compares. If anything differs, it stores the original bytes.

What an archive from someone else could try, and what stops it, is in [SAFETY.md](SAFETY.md).

Two things are up to you. Furl doesn't extract a new archive to check it unless you ask for that: turn on **Test new archives** in the settings, add `--test` on the command line, or use **Test** or `furl t photos.furl` at any time. And if an archive gets damaged later, for example by a failing disk, Furl notices but can't repair it. So keep a second copy of everything that matters.

Furl has had bugs too, and the [changelog](../CHANGELOG.md) names them. Version 1.5.0 made some archives at Maximum that only later versions can open. Before 1.5.5, Furl on Windows packed symbolic links to files as empty files. Before 1.7.2, files in a backup could be damaged in rare cases after you had deleted old versions. All three are fixed.

<details>
<summary><b>In more detail</b></summary>

- Besides the contents, an archive keeps names, the date of the last change and attributes such as "hidden". On Linux, it also keeps the permissions.
- On Windows, a link counts as what it points to. Some links point outside the folder you're packing, and then the archive contains more than that folder. The app shows you these links and asks. `furl` tells you about them, and leaves them out with `--links-outside skip`. On Linux, links are stored as links.
- If part of an archive gets damaged later, every file that doesn't need that part still comes out, and Furl names the others. Several files can need the same part: files that were packed together, copies of each other, and files with pieces in common. Data that can't get any smaller, such as photos and videos at Balanced, is stored as it is. Damage there only affects the file it's in, unless the archive has a password. A lost file never replaces an older one on your disk. `furl t` lists everything that's lost, without extracting anything.
- If the disk is failing and can't read parts of an archive, you only lose the files that need them. Each failed read can take seconds, so Furl never tries the same spot twice, and skips ahead if nothing could be read for a minute. It also reads what lies between two bad spots, until failed reads there have taken a minute in total. If the drive is gone, it stops right away. This also works for ZIP, 7z, RAR, ZPAQ, TAR and ISO files. Archives compressed as one stream, like `.tar.gz`, can be read up to the first bad spot. Furl won't change an archive if the disk can't read everything it needs for that.
- If a file unpacks incorrectly although the archive is fine, Furl tries again. If it works this time, you get the file and a hint that your PC's memory may be faulty. If it's wrong in the same way, the file was already damaged when it was packed, and Furl tells you.
- Nothing is left half done. A new archive has a different name until it's complete. If you extract over an older file, that one stays until the new one is complete and checked. If you add to an archive or delete from it, the old one only goes once the new one is safely on the disk, so a power failure costs you neither.
- Tests pack made-up files of every kind at all levels, extract them and compare every byte. They change archives, cancel jobs at any moment, and cut off writing as if the power had failed. They also open archives made by released versions, from 1.0.0 on.
- A program called a fuzzer creates archives that are wrong on purpose but have the right checksums. With these, Furl must not crash, use up all memory, or write outside the folder you chose.
- The tests and the fuzzer run on Windows and Linux for every change on GitHub. They are in [`crates/furl-tests`](../crates/furl-tests), and [DEVELOPMENT.md](DEVELOPMENT.md#testing) explains them.
- The checksums have 64 bits, of which 32 are kept for blocks. They find accidental damage. Against someone who changes an archive on purpose, only a password helps.
- A matching checksum doesn't prove that two files are identical: swapping two numbers can leave it unchanged. So Furl compares the contents before it treats two files as the same.

</details>

## Versions of a folder

An archive can keep every state of a folder, like a backup that you make again and again. Furl looks at the size and date of each file, reads only those that have changed, and stores only what's new in them. You can open every version like an archive of its own, and delete old ones to get their space back. If the PC turns off halfway through, all earlier versions are still there. [Furl Backup](FURL-BACKUP.md) makes such archives on a schedule.

<details>
<summary><b>In more detail</b></summary>

- Such an archive grows at its end. Two small pages at its beginning take turns saying what counts. Furl writes everything new first, makes sure it's on the disk, and only then writes the page that isn't in use. Until then, the other page still describes the state before. Each page also has a copy of the first bytes of the archive, without which nobody could read any of it.
- Size and date come from the files themselves, not from their folders. On Windows, the folder can be out of date: a file that was changed through another of its names (a hard link), or that a program still has open, looks there as it was before.
- Size and date can mislead: some tools give every file the same date, and two folders with the same name can have files that look alike. So Furl also reads a file again if it was changed or put there after the last version, whatever its date says, if its folder was swapped for another one, or if the archive has had other contents for a file that looks the same. To notice a swapped folder, each version remembers which file on the drive it saw: NTFS and the usual Linux drives have a number for every file, which stays the same when you rename or move it. That takes a bit longer now and then, for example after you've moved everything to a new drive, but no extra space. If you want to be completely sure, `--read-all` reads everything.
- If a file or a whole drive can't be read right now, the new version keeps it as it was in the one before, and `--keep` deletes nothing this time. The new version also notes which files these are, so next time, Furl compares them with the last version that really saw them. If two folders with the same name go into one archive, nobody can always tell whose file it was. So it stays next to the current ones, with a number in its name. If there are many of these, some are only in the earlier versions, which stay as well.
- On Windows, `--shadow-copy` has Windows make a copy of each drive as it is at one moment. That takes a few seconds and hardly any space, because Windows only sets aside what changes on the drive from then on. Furl reads all files from there, so none of them is locked, and none changes while it's being read. For a program that has its files open, they look as if the power had failed at that moment. The copies are gone as soon as Furl is done.
- Changed files are compared with their earlier versions. Furl also remembers a fingerprint (SHA-256) of every piece of about 64 KB, so it recognizes contents again if a file has moved or has a new name. That also makes it quick to add a new version of a large file, such as a virtual disk: Furl only reads the file, and hardly anything from the archive.
- [Furl Backup](FURL-BACKUP.md) saves a whole PC as images of its drives. NTFS keeps a list of changes, its change journal, so for later versions Furl only reads the parts of the drive where something has changed, and takes the others from the version before. Whatever isn't certain is read, such as files that were open during the last backup, and files that Windows or a driver can change without an entry in that list. After a power cut, everything is read. As a check, Furl Backup also reads and compares everything after 3 days, and then every 30 days.
- When you go back to an earlier version, Furl only writes the files that differ. It unpacks that version and compares it with the files on your disk.
- From the second version on, Furl checks a new version before it counts, and reads up to 2 GB for that. First come the parts of older versions that the new and changed files use again: if one is damaged, Furl stores those contents once more and tells you. Then it reads back the new files themselves, as far as they fit.
- What doesn't fit into these 2 GB isn't checked, and neither are files that haven't changed. `--test` checks everything in the new version, and `furl t` the whole archive.

In the source: [`versions.rs`](../crates/furl-engine/src/archive/versions.rs), [`ledger.rs`](../crates/furl-engine/src/archive/ledger.rs), [`older.rs`](../crates/furl-engine/src/archive/older.rs), [`since.rs`](../crates/furl-engine/src/image/since.rs).

</details>

## Passwords

In a password-protected `.furl` archive, Furl encrypts the contents of your files, their names and their sizes. It uses AES-256, a widely used standard. There's no second way in: if you forget the password, you can't open the archive any more. In ZIP archives, file names stay visible.

A `.furl` archive has one password for everything in it, or none. If you try to add files with a password to an archive that has none, Furl refuses instead of storing them unprotected.

<details>
<summary><b>In more detail</b></summary>

Every block and the table of contents are sealed separately with AES-256-GCM. The seal of a block covers its place in the archive. The seal of the table of contents covers the beginning of the file, which says where to find it. So nobody can change or swap them unnoticed. (The beginning is covered from version 5 of the format on. In older archives someone could change it, but then the archive simply wouldn't open.)

The key comes from the password through PBKDF2 with HMAC-SHA-512, 210,000 rounds and a random salt. That makes every guess slow, but a short password can still be guessed.

On Windows, all of this comes from the system. On Linux, AES-256-GCM and SHA-512 come from the RustCrypto project, and Furl's own code builds PBKDF2 from SHA-512.

Anyone can still see that it's a Furl archive and how large it is.

In the source: [`crypto.rs`](../crates/furl-engine/src/archive/crypto.rs).

</details>

## Where is the catch?

<!-- evidence: how-catch -->
In our [benchmarks](BENCHMARKS.md), Balanced makes archives 6% smaller than 7-Zip Ultra on average, for data that we didn't use to choose its methods. Packing takes between 40% less and 76% more time than with zstd at its default. Four things make that possible:
<!-- end -->

- **All cores work.** The PC in the benchmarks has 12, and Furl uses them all. By default, zstd uses up to four threads. (A **thread** is one line of work. Here, every core handles two.) Added up over all cores, Furl does more work than zstd, not less.
- **Newer CPUs** can work on 32 bytes in one step (AVX2: Intel since 2013, AMD since 2015, but not all of their low-cost models). Without it, and on ARM64, Furl takes two steps of 16 bytes. The archives are identical, but on the same PC that takes 10–20% longer.
- **The right method saves time.** A method that fits the data doesn't need to search for long. Where there's nothing special about the data, as in small folders of text, the lead over 7-Zip is small.
- **Many files at a time.** For folders, zstd needs `tar`, a program that puts all files into one and reads them one by one. Furl reads many at once. With a single large file, that advantage is gone.

What you pay:

<!-- evidence: how-memory -->
- **Memory.** For a 5.9 GB folder, Balanced needed 1.4 GB to pack and 2.2 GB to extract, Maximum 2.2 GB and 2.2 GB. zstd needed about 0.1 GB. Part of what Maximum uses for large folders only saves time: up to half a gigabyte for the search for repeats that are far apart. On a PC with 8 GB, or if other programs need the memory, Furl makes do with less and goes through the data several times instead. The archive is the same. Fewer threads need less memory, too. To pack 189 MB of programs, Balanced needed 731 MB with 24 threads, 495 MB with four (`-t 4`, or **CPU threads** in the settings) and 348 MB with one. Fast needed 480 MB, 320 MB and 285 MB. If there isn't enough memory, Furl tells you and leaves nothing half done.
<!-- end -->
- **A busy PC.** Furl keeps all cores busy. `-t 4` limits it to four threads. The fewer cores there are, the smaller its lead: with eight, zstd packs almost everything faster than Balanced ([numbers](BENCHMARKS.md#performance-with-fewer-cpu-cores)).
- **A young format.** Version 1.0 came out in December 2026. ZIP and 7z have been around for decades. Don't expect other programs to open `.furl` files.

Where others are better:

<!-- evidence: how-tar -->
- **Source code in one `tar` file:** Balanced makes it 10% larger than 7-Zip Ultra, and takes 37% longer than zstd.
<!-- end -->
- **Folders with only one kind of text,** above all XML, C headers and HTML: 7-Zip has a method for text, PPMd, that can beat Furl there, though not at Ultra.
- **Speed above all:** zstd packs single files faster with `-1`, and some also with all threads (`-T0`), into larger archives. Maximum always takes longer to pack than zstd at its default, and often longer to extract.
- **Many small files and a virus scanner:** the scanner was off in the benchmarks. The one in Windows slows down programs that aren't signed, like Furl, so thousands of small files can take longer to extract than with the `tar` that comes with Windows.

## Questions and answers

**Is it another program under a new name?** No. The format, the engine and its methods were written for Furl, first in C++ and since version 1.2 in Rust. The ideas aren't new. Many are decades old, and the sections above name them. For `.furl` archives, the engine doesn't use anyone else's compressor: the [few packages](../crates/furl-engine/Cargo.toml) it's built with connect it to the system and the graphics card, or encrypt on Linux. 7-Zip's `7z.dll` comes along unchanged, but like the system's archive library, it's only there for other formats such as 7z and RAR. On Windows 10 it also packs 7z, TAR.XZ and TAR.BZ2, which that system's library can't. [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) lists everything that comes from others.

**What if Furl disappears one day?** Everything you have keeps working. `furl.exe` needs no installation and no internet, so keep a copy next to your archives, plus `FurlNoAVX2.dll` in case you'll need it on an old PC. The source code for Windows and Linux is public under the MIT License, so anyone can continue it. [FORMAT.md](FORMAT.md) describes the format, and points to the code for the last details. Every new version has to open the archives of all earlier ones, and tests make sure of that. If other programs should be able to open your archive, choose ZIP, 7z or TAR. Furl makes those too.

**Can I keep working while Furl packs?** Yes. Furl uses everything the PC has, so a large job can make other programs stutter. Then press **Background**, or add `--background` on the command line: everything else gets the CPU and the disk first. We tested it with a program that draws a picture 60 times a second. Next to Furl, 3 out of 100 pictures came too late. With Furl in the background, none did. If the PC has nothing else to do, the job doesn't take longer that way, unless its files have to be read from an SSD: that can take half as long again.

**How were the benchmarks run?** By the project itself, on one PC, partly with public datasets and partly with our own. [BENCHMARKS.md](BENCHMARKS.md#how-we-measured) lists the hardware, the data and the steps, so you can repeat them, and it shows the cases where Furl loses. Sizes should be the same on every PC. Times depend on your CPU, disk and virus scanner.

## Check it yourself

Open PowerShell from the Start menu and pick a folder you know, here `D:\Photos`:

```
furl a test.furl D:\Photos          # pack it
furl t test.furl                    # unpack it in memory and compare all checksums
furl x test.furl -o D:\Unpacked     # extract it to another place, as D:\Unpacked\Photos
```

(The installer can add the `furl` command. With the portable version, it's `.\furl.exe`.)

Now compare the two folders. With these lines, Windows calculates a checksum (SHA-256) for every file, without Furl. If they print nothing, all names and contents are the same:

```powershell
function Sums($folder) {
    Get-ChildItem -LiteralPath $folder -Recurse -File -Force | Get-FileHash |
        ForEach-Object { $_.Hash + $_.Path.Substring($folder.Length) }
}
Compare-Object (Sums D:\Photos) (Sums D:\Unpacked\Photos)
```

Write out the full folder paths, without `\` at the end. On Linux, `diff -r ~/photos ~/unpacked/photos` compares byte by byte.

To repeat the benchmarks, you need Windows, Python 3.12 or newer, 7-Zip, zstd and Furl's source code:

```
python bench\compare.py --furl path\to\furl.exe --zstd path\to\zstd.exe D:\Photos
```

The script packs and unpacks the folder with all three programs in turn, compares the results with the original, and prints sizes, times and memory. Read more about the [published numbers](BENCHMARKS.md#run-the-benchmarks-yourself) and about [measuring](DEVELOPMENT.md#measuring).

## Words

- **Block:** a part of the data that is compressed and checked on its own.
- **Byte:** the basic unit of a file. A KB is a thousand bytes, an MB a million, a GB a billion.
- **Checksum:** a number calculated from all bytes of something, to notice when one of them changes.
- **Core:** a part of the CPU that works on its own. **Thread:** one line of work in it.

## Where to read on

- [BENCHMARKS.md](BENCHMARKS.md): all numbers, and where Furl doesn't win
- [FORMAT.md](FORMAT.md): how an archive is laid out, for programmers
- [RESEARCH.md](RESEARCH.md): what we tried, including what didn't work
- [DEVELOPMENT.md](DEVELOPMENT.md): how Furl is tested and measured
- [The source code of the engine](../crates/furl-engine/src)
