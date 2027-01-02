# Roadmap

Where Furl is going, what's being worked on, and what has been decided. For what's new in each version, see the [changelog](../CHANGELOG.md). Ideas for smaller archives are on the [dream sheet](DREAM-SHEET.md), and results of past trials in [RESEARCH.md](RESEARCH.md).

| Level | Goal |
|---|---|
| **Balanced** `-2`, the default | Smaller archives than 7-Zip Ultra, and no slower than zstd at its default. This is the main goal, and every decision is measured against it. |
| **Fast** `-1` | Smaller archives than zstd at its default, and faster in both directions. |
| **Maximum** `-3` | Much smaller archives than 7-Zip Ultra, still many times as fast. |
| **Ultra** `-4` | The smallest archives, even when compressing and extracting take longer. Ultra stays opt-in. |

**How we work:** every kind of data counts, not the total. What we choose with some data, we confirm with other data. What doesn't help is left out, and its numbers are written down. Every archive made by a released version will open forever.

## Now

**1.7 is out** since 30 December 2026: smaller archives for many kinds of files, backups that notice more changes, and more intact files from damaged archives and failing disks. The format is still version 5. **1.7.1** followed on 31 December with one correction: a backup now notices if you swap a folder for another one that looks the same. **1.7.2** came the same day: files in a backup could be damaged after old versions had been deleted, and that's fixed.

**1.8 is being made.** Ready so far:

- **Open more:** ZPAQ archives with all their versions, and [virtual disks and images of drives](GUIDE.md#open-disk-images), with a folder for each partition. The command line tool gets single files out of an image in a `.furl` archive without extracting the image. Furl also shows what's inside an archive before you type its password.
- **Smaller archives** for small folders, tables, backups of PostgreSQL and more kinds of sound files: over 309 kinds of files, 0.35% at Balanced and 0.7% at Maximum. Maximum is larger than 7-Zip Ultra for 27 of them, down from 44.
- **Get more back** from damaged CAB and XAR archives, and from downloads whose end is missing. Disks that are failing give back more files, too.
- **CPUs without AVX2** work with the same download: Intel since 2009, AMD since 2011, and many cheap laptops of today. Archives are the same, and Furl is 10 to 20% slower there.
- **Backups:** keep fewer old versions the longer ago they are, such as one a day for a week and one a month for a year. There's a filter for the changes between two versions, and files with several names keep their right dates. Large files that hardly change are saved up to 9x faster. On Windows, `--shadow-copy` also saves files that are open in other programs.
- **The app** says when there's an update, without slowing down.

Still to come, these first:

- [ ] [#18](https://github.com/rockenrooster/Furl/issues/18), CPUs without AVX2: it's built and tested in virtual PCs. Somebody still has to try it on a real one, and the author of #16 has offered to
- [ ] **Furl Backup** (the owner on 31 December): a simple app of its own that backs up drives and folders on a schedule, for everyone.
  1. Choose what to back up, where to and how often. Only the first backup has everything, each later one just adds what's new. You decide how many old versions stay. There are four ready-made rules, and you can make your own (the owner on 1 January).
  2. **Furl Backup Server** runs on the PC that keeps the backups. Your other PCs find it on the network and connect with a passcode. They can add and restore backups, but not delete any, so old backups survive if one of these PCs is hacked. Backups to a USB drive or a shared folder work too, but without that protection.
  3. Get back single files, also from the backup of a whole drive, or the whole PC: start from a USB stick that Furl Backup has made and choose a version. If that stick is too old for your backups, Furl Backup tells you in time. The new drive may be smaller, as long as everything fits.
  4. Furl Backup stays quiet unless a backup fails or hasn't run for days.
  5. Backups stay out of your way. Each backup profile has its own CPU and disk priority, both at the lowest setting by default, and a speed limit for the network if you want one. You can also limit its CPU threads, and while it runs you see its speed, files, memory and time left (the owner on 1 January). Restoring runs at normal priority.

  6. It comes with Furl's installer, as a checkbox that's off by default, and Furl's updates bring it up to date as well (the owner on 1 January). It looks for updates once a day and shows a banner. If you turn on automatic updates, it installs them by itself when nothing is running, and a PC and its backup server keep each other up to date.

  Built so far: the app with its window, the service that makes the backups, the server, the installer and the updates. All of it has been tried in a real Windows on a virtual PC, except for the newest parts of the installer. Restoring a whole PC works there as well, also onto a smaller drive. The USB stick has restored whole PCs with Windows 10 and 11 there. It's still being tested and corrected, and will be added after that. Then a restore on a real PC is the last step. [How to use it](FURL-BACKUP.md).

  Every backup is a normal `.furl` archive that Furl opens.
- [ ] **A tray icon for Furl Backup** (built, being tried; the owner on 1 January), on by default: see whether everything is fine, a backup is running, or something needs you. Right-click to back up now, pause or open Furl Backup. The backups don't depend on it, and you can turn it off.
- [ ] **A history for each backup** (built, being tried; the owner on 1 January): when it ran, how long it took, how much was read and added, and why one failed, with the most important numbers on top.
- [ ] **Delete versions on the backup server** (built, being tried; the owner on 1 January): its owner sees all versions of every PC's backups and can delete any of them, or a whole backup. Only there, with administrator rights, and never over the network.
- [ ] **Changes between two backups of a whole PC** (built, being tried; the owner on 1 January): which files on the drive are new, changed, moved or deleted, and not just that the disk image has changed.
- [ ] **Continue an existing backup** (built, being tried) (the owner on 1 January), for a PC that has lost its settings: after a fresh installation of Windows, or on a new PC. `New backup` lists backups at the chosen place that no job on this PC belongs to, and offers to continue one, with all its old versions. On a backup server, its owner gives the new PC a code for the backups of the old one. Nobody else can take over the backups of another PC.
- [ ] **Quick later backups of a whole PC** (built, being tried) (the owner on 1 January). 1.8.0 waits for this. Each one only adds what's new, but it reads the whole drive to find that out, so the second one takes as long as the first. Furl should read only what has changed since then: what NTFS itself and its change journal say has changed, and everything whenever that isn't certain. No driver of our own. A backup that misses a change is worse than a slow one, so this needs especially thorough tests.
- [ ] **Full support for ZPAQ archives** (the owner on 29 December), including those made with [zpaqfranz](https://github.com/fcorbelli/zpaqfranz):
  1. Done: open, list, extract and test `.zpaq` files, with every version in them, multi-part and encrypted archives. JPEG files that zpaqfranz has packed with `-jpg` take minutes.
  2. Create them and add new versions, so that zpaq and zpaqfranz can read the result.
  3. Convert a `.zpaq` archive with all its versions to `.furl`.

  zpaqfranz is under the MIT License, so its code can serve as the reference.

## Next

**Smaller archives, for all kinds of files.** Wide goes before deep (the owner on 29 December): what helps many kinds of data a little comes before what helps one of them a lot, unless that is cheap. What counts is the average over all kinds, and how many of them 7-Zip still makes smaller. With 1.7, the 339 folders of the [benchmarks by file type](BENCHMARKS-KINDS.md) are about 7% smaller than with 7-Zip Ultra on average, and 71 of them are still larger. The [dream sheet](DREAM-SHEET.md#what-comes-next) has the whole list.

- [ ] **Kinds of files that we didn't have** (the owner on 30 December: "all file types, even ones that we don't have"). 80 more are measured now, from backups of databases to e-books and weights of language models. Backups of PostgreSQL and sounds of older programs are corrected. Next are those where Furl is still furthest behind 7-Zip at Balanced: raw video, backups of Redis, WebAssembly and object files of compilers
- [ ] The better search that 1.7 has for up to 8 MB at Balanced, for up to 16 MB
- [ ] Maximum is never larger than Balanced. For 12 of 309 kinds it still is, before it was 34
- [ ] Small folders at Balanced: those with 1 to 8 MB take about 1.4x the time of zstd, mostly because Furl opens packed files in them. In turn they are smaller than with 7-Zip Ultra
- [ ] Programs at Balanced: blocks that copy from each other, if that takes no longer than now
- [ ] Find contents that are already in the archive when files are added later, also inside a ZIP. Within one go that works well: a ZIP of 1.2 MB of XML files next to the files themselves costs 7 KB. Saved as the next version it costs 35 KB, and added to an archive without versions 81 KB
- [ ] Source code in one TAR file, and large texts at Maximum and Ultra: larger blocks to sort, and what bsc-m03 does better behind the sort (the owner on 29 December). bsc sorts the first gigabyte of Wikipedia in one piece and makes 164 MB of it, Furl sorts 16 MB at a time and makes 196 MB at Ultra. Larger blocks need more memory and a new version of the format

**After that, version 6 of the format**

- [ ] **Recipes** (the owner on 29 December). An archive says itself, for each block, with which simple steps its data has been taken apart: records into columns, numbers into bytes, differences to the neighbour, to the row above or to the picture before, some fifteen in all. Furl looks for the best recipe by itself. One mechanism for many kinds, and later versions can learn new ones without a new format. First a trial with some twenty kinds, [what it has to show](DREAM-SHEET.md#recipes)
- [ ] Photographs at Balanced, textures of games, tables with prices
- [ ] Backups go on when version 6 comes. **Version 6 can't be released without this:** a backup server can switch the archives it has to the new format, and a test continues backups from Furl 1.8 on a server

**Damaged and incomplete archives**

- [ ] Repair single wrong bits, the most common damage from faulty memory. Built, and still being tested
- [ ] Repair larger damage: some percent more in an archive, from which Furl makes damaged places good again
- [ ] Incomplete archives, such as interrupted downloads. Cut-off `.tar.gz` files give all their complete files since 1.7, and 1.8 says that the end is missing. It also saves the readable part of half a `log.txt.gz` as `log (incomplete).txt`. Still open:
  - In version 6 of the format: get files out of a `.furl` archive without its end. Today the list of files is only there

**Backups**

- [x] New versions of large files, such as drive images: Furl now recognizes every unchanged piece, also if part of it is elsewhere in the archive. If nothing has changed in a 2.4 GB file, another version takes 1.5 s instead of 13, and one of a complete Windows 11 disk 27 s instead of two minutes
- [ ] Notes about which file it was with more than 9 or 12 bits, in the next version of the format. A swapped file that lies all alone is missed once in 511 or 4,096 times

**Tests** (from the last audit of 30 December)

- [x] The fuzzer also spoils what is inside of packed sounds, photos and tables, and tries `.tar.bz2`, `.tar.xz` and `.tar.zst`

**The app** (from the audit of 30 December)

- [x] **Hear of updates when Furl starts** (the owner on 30 December): Furl looks at every start and shows a banner under the title bar. It may never slow down the app or get in anybody's way
- [ ] Start tests and "Unfurl here" of very large archives without preparing a list that nobody sees
- [x] In other file managers on Windows 11, Furl no longer stands twice in the right-click menu

**Everywhere**

- [x] Open virtual disks (VHDX, VMDK, QCOW2, VDI) and images of drives (NTFS, FAT, ext4) and get files out of them. A complete Windows 11 takes 3 seconds
- [x] The same for an image that lies in a `.furl` archive, without extracting it first: `furl x backup.furl/C.vhdx Users/Anna/letter.docx`. It takes 4 seconds with a complete Windows 11 packed at Balanced. So far only the command line tool can do it
- [ ] Files in such images that Windows has compressed in its own way (XPRESS and LZX, as `compact /exe` does it). Furl names them today. In a fresh Windows 11 they are about 500 of 150,000
- [ ] Open ISO files that use UDF, such as those of Windows and most DVDs. Today Furl only shows a note that is in them
- [ ] More codecs in 7z archives: Zstandard works since 1.6. Brotli, LZ4, LZ5, Lizard and Density are not known yet
- [ ] [#13](https://github.com/rockenrooster/Furl/issues/13): somebody who speaks Chinese reads the translation, also the texts that changed in 1.7
- [ ] A full editing pass of [the development guide](DEVELOPMENT.md). [How Furl works](HOW-IT-WORKS.md) and [the format](FORMAT.md) are done

**Numbers that people believe.** Done: data that Furl was not made with, 14 public collections, 13 programs, memory, processor time, few cores.

- [ ] What each part of Furl brings, switched off one at a time
- [x] From 1 KB to 100 GB, and a million files ([numbers](BENCHMARKS.md#from-one-file-to-a-million)): time and memory grow no faster than the data
- [x] Repeat the public benchmark on a PC that has nothing of ours: [on GitHub's computers](https://github.com/rockenrooster/Furl/actions/workflows/benchmark.yml), with the same sizes
- [ ] Results of others, good and bad ones

## Known limitations

**Backups with several folders of the same name**

- If one of them is away while files of the same name change again and again in the other one, at most twice as many old copies stay in the newest version as there are folders. The others are in earlier versions, which `--keep` leaves alone as long as that lasts.
- Since 1.7.1, each version notes which file on the drive it saw, so Furl notices if another file with the same name, size and date has taken its place. There are two exceptions: the first version that you add to an archive from an older Furl, and drives that don't number their files reliably, such as FAT, exFAT, ReFS, network drives and drive pools. If you swap a folder for another one there, use `--read-all` once to read every file again. On Linux, this also goes for drives with the old version 4 of XFS (from before 2015), and for all but ext4 and F2FS drives if Linux is older than 4.11, because nothing tells two such drives apart there. The note is short, so if you swap a single file, or a folder with only one file in it, Furl misses that about once in 4,000 times (once in 500 on Linux, if the file has unusual permissions).
- On FAT, exFAT, network drives and drive pools, Furl can also miss a change to a file if its size and date stay the same. `--read-all` finds it.

**Other programs that change something at just the wrong moment**

- On Linux, a folder that becomes a link while Furl extracts into it. On Windows, a link that is changed between the question about links and the reading.
- Between the last look at a file that is to be replaced and the replacement.
- On disks that cannot replace an open file, and on Linux disks without `RENAME_NOREPLACE` and hard links. Copies of Furl on the same PC wait for their turn, but not those in Linux containers with a network of their own.

**Not there yet**

- Linux: the app, owners and access lists, extended attributes, hard links, the graphics card, packages for distributions.
- Drive images: FAT, exFAT and ReFS without their free space, and in the app, getting a single file out of an image that is still in its archive. Drives with sectors of 4 KB and NTFS can't be looked into. Nobody has tried them on a real drive of many hundred gigabytes.
- Self-extracting archives cannot keep versions.

**Not tried, or not known**

- Failing disks have only been tested with simulated read errors, not with a real one.
- How long it takes to ask many files for size and date on a cold disk or a network drive.
- The entry in the Windows 11 menu on many different PCs.
- Two tests with a graphics card fail on a virtual Windows 10 without a real card.

## Decisions

**The format**

- New archives have the newest version that they need: 5 now, and 6 only if something is in them that needs it. Older versions of Furl say that they are too old.
- Changing an archive keeps what is packed already as it is.

**The levels**

- Ultra is an option that is off: a switch in the settings, `-4` on the command line. It takes up to eight times as long to extract as Maximum, and people are told so.
- Text is foretold letter by letter at Ultra alone, because whoever unpacks has to do that work again.
- Balanced opens packed files only as far as it is quick; Maximum opens everything.

**The programs**

- The menu of Windows 11 comes with a package that nobody has signed. If a later Windows refuses it, the entry is still in the old menu.
- The library of Windows opens rare kinds of archives, `7z.dll` the rest. No further library: somebody would have to follow its security fixes.
- Linux has the command line tool. The app is made of parts of Windows.
- Drive images are still experimental. Furl Backup depends on them, so they have to be as reliable as everything else before 1.8 comes out.
- Furl Backup is a separate app, but part of this project. It needs administrator rights and runs in the background, and Furl itself never should.
- It has a server from the start (the owner on 31 December). A PC that can delete its own backups can't protect them from whoever hacks it, even if the password is stored safely.

**Working together**

- `main` is what has been released, `dev` the next release, `experimental` what is not ready.
- A pull request that we solve in our own way stays open until its issue is fixed.
- No code from projects without a licence that allows it, such as [CompressionAlgo](https://github.com/Dizzident/CompressionAlgo), whose ideas have led to Ultra.

## Open decisions

- For how many cores is the goal meant? Balanced packs as quickly as zstd with 16 cores, but takes longer for most data with 12 or fewer ([numbers](BENCHMARKS.md)). More speed would cost size.
- `furl.exe` alone, without the `7z.dll` that comes with it, takes the one of an installed 7-Zip. Version 22.01 crashes with some damaged ZIP files, and Furl with it. Is Furl to refuse old ones?
- A signature for the programs, so that Windows does not warn: SignPath signs open source for nothing if they accept the project, Certum takes from 69 euros a year.
