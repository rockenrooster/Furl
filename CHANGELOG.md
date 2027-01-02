# Changes

What's new in each version. The app shows these lines when it offers an update.

## 1.8.0

### Important

- Fixed: replacing a file called "unnamed" in a ZIP, 7z or TAR archive could delete a second file that had no name of its own.
- Fixed some CAB files and virtual disks being able to make Furl open a device of your PC, such as a serial port.

### New

- **Furl Backup**, a new app that backs up your files or your whole PC on a schedule. To get it, download `Furl-Setup.exe`, run it and tick "Install Furl Backup".
- Back up to a drive, a shared folder, or another PC with Furl Backup. That PC keeps old versions safe, even if ransomware gets onto yours.
- Later backups of your whole PC only read what has changed, so they're much quicker. You may have to restart your PC once first.
- If your PC doesn't start any more, restore all of it from a USB stick, even to a smaller drive. Make the stick in Furl Backup while your PC still works.
- Get single files back from any backup, see what changed between two backups, and choose how many old versions to keep.
- If you've reinstalled Windows, Furl Backup can continue the backup you already have.
- Open virtual disks and drive images (VHDX, VMDK, VDI, QCOW2, NTFS, ext4 and more) and get single files out of them.
- Open ZPAQ archives, including those made with zpaqfranz, with every saved version.
- Furl now runs on PCs whose CPU doesn't have AVX2: Intel since 2009 and AMD since 2011.
- See what's in a ZIP, 7z or RAR archive before you type its password.
- A banner tells you when there's an update. After the update, your archive opens again.
- On the command line, `furl s --keep 7d4w12m` keeps fewer versions the older they are, and `--shadow-copy` saves files that other programs have open.

### Improved

- Backups of large files that have hardly changed, such as virtual disks, are up to 9x faster.
- Smaller archives for small folders, tables of numbers, and more kinds of sound files. WAV files are compressed about 30% faster at Maximum and Ultra.
- You get more files back from damaged CAB and XAR archives, interrupted downloads and failing disks.
- Testing an archive with many versions of a large file, such as a disk image, is up to 16x faster.

### Fixed

- If part of an archive with versions is damaged, new versions no longer rely on it. Furl saves those files again and tells you.
- Furl could call an archive with a password damaged if you opened it just as a new version was being finished.
- Files such as `aux.c` keep their name when you unfurl them on Windows 11.
- A damaged version of a backup can now be deleted.
- Images of a virtual PC that was switched off without shutting down could miss its newest files. Make a new image of such disks.
- On Linux, a password typed right when Furl asked for it could appear on the screen.
- Several smaller fixes, including wrong dates on some files and archives that got larger than their contents.

## 1.7.2

### Important

- Important if you keep backups in an archive and have deleted old versions, by hand or with `--keep`: in rare cases, every later backup failed, or a file in it was damaged without an error. That's fixed. Save a new version now: Furl reads the files that may be affected again from your disk. Test the archive to see whether older versions are damaged.
- Important if you share archives: an archive could contain single words from a job that you had cancelled, or that had failed, just before in the same window. That's fixed. Your files always came out right.

### Fixed

- If a file was already damaged when its archive was made, Furl no longer says that your PC's memory may be faulty.

## 1.7.1

### Important

- Important if you keep backups in an archive with versions: Furl now notices if you swap a folder for another one whose files have the same names, sizes and dates. Until now, the backup could keep the old files. If you've ever done that, save a new version once with `--read-all`.

## 1.7.0

### Important

- Important if you keep backups in an archive with versions: if you renamed or swapped folders, or backed up several with the same name, Furl could in rare cases keep the wrong one of two files with the same name, size and date. That's fixed. To be sure the latest version is right, save a new one once with `--read-all`.
- Important if you have a damaged archive: try it again with this version. Furl sometimes skipped files that were still intact, rejected the right password, or got nothing out of an incomplete `.tar.gz` download.
- Important if you've extracted single files from a `.tar.gz` or similar archive: if the archive was damaged, Furl didn't tell you and could replace a good file with a damaged one. Now it warns you and keeps your file.

### New

- Test new archives right after creating them. Turn it on in the settings, or use `--test`. If something is wrong, your old archive stays as it was.
- See what changed between two versions of a folder: click `Changes` in the version list, or run `furl v work.furl 1 3`.
- Go back to an earlier version of a folder without rewriting everything. Furl skips files that are already identical and doesn't ask about them.
- Furl recovers everything it can from archives on a failing disk, and lists the files that are lost.
- If a file only extracts correctly on the second try, Furl warns you that your PC's memory may be faulty.
- Open `.lz4` and `.tar.lz4` files on Windows. Until now, that only worked on Linux.

### Improved

- Small folders (up to 8 MB) are about 3% smaller on average at Balanced.
- Large texts are 6–9% smaller at Balanced. A sample of Wikipedia now comes out smaller than with 7-Zip Ultra.
- Ultra no longer makes some large texts bigger than Maximum does: a sample of Wikipedia is now 7% smaller. In return, Ultra takes longer to create archives with a lot of text.
- Old Word files full of screenshots are up to 20% smaller at Maximum.
- Backups now notice files that changed but kept their size and date, on NTFS, ReFS and Linux. If you've deleted old versions, the first backup with 1.7 reads most files again and takes longer, once.
- Archives with very many files open about 4x faster, and very large folders show their files right away.
- Programs and source code packed at Maximum extract up to 10% faster on PCs with many cores.
- Clearer texts everywhere. Warnings now say exactly what will be replaced or deleted.

### Fixed

- Fixed Furl not starting on Windows 10 1809 to 1909 (including LTSC 2019) and Windows Server 2019.
- Fixed archives up to 3x too large at Maximum and Ultra when a program contained an unfinished WAV header.
- Fixed tiny malicious archives being able to make Furl use more than 8 GB of memory.
- Fixed Furl calling files such as `7z.dll.gz` damaged.
- Fixed intact files in a ZIP being called damaged because they have a different password.
- Fixed a rare problem with TAR archives: deleting or replacing a file could make other files in the archive unreadable. Furl now refuses such changes.

## 1.6.1

### Fixed

- Fixed the Ultra setting turning itself off after a restart.

## 1.6.0

### Important

- New compression level: **Ultra**, for the smallest archives. Compared to Maximum, source code gets another 10–12% smaller, large programs 5–9% and books 2–4%. The catch: extracting takes up to 8x as long. Turn it on in the settings, or use `-4` on the command line. Ultra is new, so test important archives after you create them.
- Archives made with 1.6 need Furl 1.6 or newer. Older archives still open. Adding a version to an older archive upgrades its format, so you'll need Furl 1.6 or newer to open it afterward.
- If an archive from Furl 1.5.7 or earlier holds versions of two folders with the same name, Furl rereads both folders the next time you save a version. This repairs file mix-ups that Furl 1.5.6 and earlier could cause.

### Improved

- Smaller archives at every level: mixed files by 6–8%, ARM64 programs by 5–6%, source code by 1–3%.
- Tables of numbers, such as GPS tracks and price lists, take up about half as much space.
- GIFs are 25–33% smaller, and mailboxes full of attachments 20–33% (Balanced and above).
- Programs with lots of icons pack much faster: Notepad++ in a tenth of the time.
- Maximum is up to 15% faster on large folders and uses up to a third less memory.
- Folders with thousands of small files extract up to 12% faster, and archives with very many files open in a third less time.
- Archives with versions can still be opened if their first 64 bytes are damaged.
- Furl now notices if someone tampered with the header of a password-protected archive.
- Furl can now open 7z archives that use Zstandard.
- New Linux package for ARM64.
- Experimental: `furl m system.furl C: --disk` saves an image of a whole system disk. It extracts to a virtual disk (.vhdx) that can boot.

### Fixed

- If the newest version in an archive was damaged, Furl silently showed the one before it. Now it tells you.
- Archives with more than 100 million files could be created but not opened.
- Windows no longer asks "Do you want to open this file?" when you pack downloaded scripts or programs from the right-click menu.

## 1.5.7

### Important

- Security: opening an `.lz4` file with the command line tool could run a program called `lz4.exe` from the same folder. On Windows 10 this also affected `.zst`, `.lz` and `.lzma` files. All earlier versions have this problem, so please update.
- Security: "Show folder" in the app could run a program with the same name as the folder, such as `Harbour.exe` next to `Harbour`. Opening a file without an extension had the same problem.
- Security: graphics drivers and Explorer extensions could load DLLs from the archive's folder. Furl now blocks this.
- TAR files, uncompressed 7z files and split ZIP files that ended with a ZIP file were only partly extracted, usually without an error. The archives are fine: just extract them again.
- `--keep` could delete the last backup of a file that couldn't be read at that moment.
- A new version in an archive could miss the latest changes to hard-linked files or to files open in another program. Creating another version fixes this.
- Backups of two folders with the same name could mix up files with the same name, size and date. If you have such a backup, run `furl s ... --read-all` once.
- Linux: if two people changed the same archive at the same time, one person's changes could get lost.

### Improved

- Damaged `.furl` archives: Furl now extracts everything that's still intact and lists the damaged files.
- Windows 11: Furl is now in the new right-click menu. In the latest Windows you'll find it under "App extensions".
- Windows 10: Furl can now create `.7z`, `.tar.xz` and `.tar.bz2` archives and open `.tar.zst` files.
- The app is now available in Simplified Chinese (简体中文).
- The app starts about 3x faster, and "Furl here" starts right away.
- Your PC no longer goes to sleep while Furl is working.
- Smoother animations, and Compact UI is easier to read.

### Fixed

- After a power failure, Furl could silently fall back to an older version in an archive. Now it tells you.
- Adding a folder could replace a file with the same name in the archive. Now both are kept.
- `furl f 4-99` deleted everything from version 4 on, even if there was no version 99.
- Adding to or deleting from an archive is now safe if the power fails right afterwards.
- Files excluded with `-x` could come back from the previous version.
- If a drive disconnected during packing, its files could end up empty in the archive. Now Furl reports them.
- Incomplete TAR, ZIP, 7z and split ZIP files are now always reported.
- "Unfurl selected" could extract everything in archives with more than 30,000 files.
- Deleting a folder in an archive could delete a file with the same name instead.
- Furl could quit without a message when Windows ran out of memory.
- Many smaller fixes for long names and passwords, links, system files on Linux, updates and settings.

## 1.5.6

### Important

- `-p` was ignored when adding files to an archive without a password, so they were stored unencrypted. Furl now refuses. If you did this, create a new archive with a password.
- `-p ""` no longer creates an unprotected archive.

### New

- The app now asks before it packs files that a link outside the folder points to. On the command line, use `--links-outside`.
- Background mode keeps your PC responsive while Furl works: click `Background`, or use `--background`.
- Compact UI fits more into every window. Turn it on in the settings.
- Furl shows how much CPU and memory it uses, and a full summary at the end.

### Improved

- Up to a third faster when Windows is low on memory.

### Fixed

- Adding a version could fail after a file was renamed and a file with its old name came back.
- The "Furl" menu entry was missing when you selected more than 100 files.
- Maximum failed on some TAR files and disc images with photos and recordings.
- If a drive or network folder disconnects during a backup, its files no longer count as deleted.
- Files that were open in another program could be missing from a new version.
- Archives no longer include older copies of themselves.
- Extracting never overwrites a file without asking, even if it was created a moment ago.
- Two copies of Furl could overwrite each other's changes to the same archive.
- Self-extracting archives could open the wrong file if one with the same name already existed.
- Several smaller fixes.

## 1.5.5

### Important

- Symbolic links to files were stored as empty files in `.furl` archives. Furl now packs their contents. If you packed folders with such links, pack them again.

### Fixed

- Linked folders are now packed too, instead of ending up empty.
- If a file or folder can't be read, the new version keeps its last known contents.
- On Windows, picking a file by name could also affect one with a similar name, such as `Maße.txt` and `Maẞe.txt`.
- `furl t` now respects `-t`, and `furl x` and `furl d` find folders that aren't listed in the archive.

## 1.5.4

- New: you can pause packing, extracting and testing.

## 1.5.3

- Deleting old versions from an archive could fail, and in rare cases adding new ones too. No data was lost, and these archives work again.

## 1.5.2

- Replacing files is now safe: the old file stays until the new one is complete. Before, you could lose it to a full disk or a damaged archive.
- Extracting can no longer overwrite the archive itself.
- If a backup source is missing, the new version keeps its last contents. Before, `--keep 1` could leave you with an empty backup.
- `furl x` no longer overwrites files in scripts or with `-q`. Use `-y` to allow it.
- Furl opens archives split into more than 999 parts, and tells you which part is missing.
- ZIP files with several passwords are no longer reported as damaged.
- Several smaller fixes.

## 1.5.1

- Important if you use Maximum: Furl 1.5.0 could create archives that wouldn't open. Furl 1.5.1 opens them again, and nothing is lost.
- Furl now double-checks every new archive before it reports success.

## 1.5.0

- New: archives can keep versions of a folder, like a backup. Only changes are stored, and you can open, extract or delete any version. On the command line: `furl s`, `v` and `f`.
- New: Furl for Linux (command line, x86-64).
- New archives need Furl 1.5 or newer.
- Balanced makes large folders about a quarter smaller. They take longer than before, but still less time than with zstd.
- Balanced handles already compressed files, such as packages and Office documents, up to 6x faster.
- Uncompressed audio is much smaller: 16-bit by about a fifth, 24-bit and 32-bit float by 30–60%.
- Photos (JPEG) are about 20% smaller with Maximum, and come back bit for bit.
- Tables full of IDs or hashes shrink to about a fifth.
- Extracting a lot of text from Maximum archives is up to 1.8x faster with a dedicated graphics card. Turn that off with `--no-card`.
- Experimental: `furl m backup.furl D:` saves an image of a drive.
- Fixed damaged archives in rare cases with unusually packed files.
- Self-extracting archives started with `-y` only unpack and don't open anything.

## 1.4.2

- Fixed a crash when extracting large folders. The archives are fine and extract with this version.

## 1.4.1

- "Furl here" no longer creates self-extracting archives after you've made one in the app.

## 1.4.0

- New: Furl recompresses files that are already compressed, such as ZIP, APK, DOCX, PNG, PDF and many installers. When you extract them, they're identical to the originals, bit for bit. Balanced and Maximum do this.
- New: self-extracting archives (`.furl.exe`) for people who don't have Furl, with password and an optional file to open afterwards.
- Archives with recompressed files need Furl 1.4 or newer.
- Self-extracting archives from 7-Zip and WinRAR now open even if their file names are encrypted.
- Adding files to a self-extracting 7-Zip archive no longer breaks it.

## 1.3.1

- The right-click menu now has a single "Furl" entry with a submenu.

## 1.3.0

- Archives over 256 MB get smaller, often by a lot: repeated data is now stored only once, no matter how far apart it is. Backups, build folders and projects gain the most.
- Such archives need Furl 1.3 or newer.

## 1.2.0

- Furl now installs for all users of the PC, so Windows asks for administrator rights. Your old copy moves over by itself and keeps its settings.
- New: "Furl here" in the right-click menu packs files right away.
- Jobs from the right-click menu now have a small window of their own.
- `.furl` files open with Furl. The installer can also set it up for ZIP, 7z, RAR and others.
- Cancelling and closing work instantly.
- Old ZIP files: names and passwords with letters like ä or é now work in the app.
- Every file that can't be extracted from a damaged ZIP is now reported.
- Furl has been rewritten in Rust. Archives and speed stay the same.

## 1.1.1

- The installer can add Furl to the right-click menu.
- Updating no longer removes `furl` from the command line (PATH).

## 1.1.0

- Balanced packs large files about 2x faster. Archives get 8–16% larger; use Maximum if you want them as small as before.
- Folders full of small files, such as source code, get up to 3% smaller.
- Maximum is 20–50% faster and needs a third less memory for large archives.

## 1.0.0

- First release: the `.furl` format, with an app and a command line tool for Windows.
- Opens ZIP, 7z, RAR, TAR, ISO, CAB and many others. Creates and edits ZIP, 7z and TAR.
- Checks for updates and installs them when you want.
