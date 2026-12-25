# Changes

What is new in each version, for people who use Furl. The app shows these lines when it offers an update.

## 1.5.0

- New: archives that keep versions. Choose "Keep versions" for a new archive, or "Versions" in an open one. Whenever you add the folder again, only what has changed is read and
  stored: a few kilobytes for 50 changed files of 4,500, in less than a second. Look into any version, extract it, or delete those you no longer need, which gives back their
  space. If the PC goes off in the middle, all earlier versions are still there. Command line: `furl s`, `v` and `f`.
- Balanced makes large folders a quarter smaller: many files of a few hundred kilobytes, more than 300 MB in all, like a program with everything that belongs to it or
  what a compiler leaves behind. 6 GB of the latter: 785 MB instead of 1,066, and 947 with 7-Zip at its strongest setting. It takes longer than before, but still
  less than with zstd.
- Balanced is a lot quicker for files that are packed already, packages and Office documents for example: a sixth of the time to pack, a third to extract. It only opens
  what is worth its time now; such archives get larger than with 1.4, but stay smaller than those of 7-Zip. Maximum opens everything, as before.
- Fast makes folders of small files 5 to 12 % smaller, for a little more time.
- Uncompressed sound gets a good deal smaller at every level. Recordings with 16 bits take about a fifth less than with 1.4; those with 24 bits or 32-bit floats, which Furl did
  not recognise before, 30 to 60 % less.
- Photographs get a fifth smaller with Maximum. Furl knows how JPEG works now, and makes the very same files again when you unpack, bit for bit.
- Lists of identifiers and checksums get as small as they should: tables full of GUIDs or hashes came out at their full size with Maximum and hardly smaller with
  Balanced, now at a fifth.
- Maximum takes about a tenth less time for source code and other text, for archives of the same size.
- Extracting much text that was packed with Maximum: from about a gigabyte on 1.3 to 1.8 times as fast on PCs with a graphics card that has memory of its own and a
  driver for Vulkan 1.3. Every block that comes from the card is checked, and without a card everything works as before. `furl --no-card` does without it.
- New: Furl for Linux, the command line tool for x86-64. Unpack `furl-1.5.0-linux-x64.tar.gz` and start `./furl`. Archives are the same as on Windows; the rights of files, symbolic links
  and names that Windows does not take are kept. For kinds other than .furl and .zip it uses the libarchive and 7-Zip of the system.
- New in the command line, and experimental for now: images of drives. `furl m backup.furl D:` keeps a whole drive as another version, without free space, page file and hibernation file, also while it is in
  use. It is extracted as a virtual disk (.vhdx), which Windows opens with a double click. There is no restore that a PC could start from. Files with the contents of a disk (.vhdx, .img) work as well. Drives in use need administrator rights.
- Fixed: an archive could come out damaged if a file in it had been packed in a very unusual way before, with more than 16 MB in a single block. The packers that we
  know do not do that. Since 1.4 Furl opens such files.
- A self-extracting archive that is started with `-y` only unpacks. It no longer opens the file that its maker has suggested, because nobody has been asked.
- Fixed: `furl d` failed if the password had been typed in instead of given with `-p`.
- New archives can only be opened by Furl 1.5 and later; earlier versions say that they were made by a newer one. This version opens all that earlier ones have made.

## 1.4.2

- Fixed: Furl could crash while it extracted large folders, usually after a few seconds. That happened if something in a later part of the archive also
  occurs in a big file (100 MB and more) further in front. Nothing is wrong with such archives: this version extracts them.

## 1.4.1

- "Furl here" in the right-click menu no longer makes self-extracting archives after you have made one in the app. That choice is for one archive only
  and is not remembered; all other kinds still are.

## 1.4.0

- New: files that are packed already get smaller, too. Furl opens what is packed inside of files, compresses the contents in its own way, and makes the very
  same files of them again when you unpack, bit for bit. That goes for ZIP, JAR, APK, NuGet, DOCX and the like, GZIP, PNG pictures, PDF, and for programs and installers
  with such data in them. If the contents also lie beside such a file, it takes next to nothing. The folder of a released program: 40 MB instead of 96, and 93 with 7-Zip
  at its strongest setting.
- Balanced and Maximum do that; they take longer for such files. Fast leaves them as they are. Archives with opened files can only be read by Furl 1.4 and later,
  earlier versions say that they were made by a newer one.
- New: self-extracting archives. Choose `.furl.exe` as the kind of a new archive, and it unpacks itself on any PC with Windows 10 or 11, for people who do not
  have Furl. You can suggest a file that is opened afterwards, a setup.exe for example. It takes 1.6 MB more. Windows usually hides ".exe", so such an
  archive is seen as "name.furl" with Furl's icon.
- They can be protected with a password, opened with Furl and changed like any other archive. For the command line there are `-sfx` and `--open`, and the
  archives themselves understand `-s`, `-y`, `-o` and `-p`.
- Self-extracting archives of 7-Zip and WinRAR also open when their file names are encrypted, and when you drop them on the window.
- Adding files to a self-extracting archive of 7-Zip no longer turns it into something that cannot be started. Furl leaves those as they are now.

## 1.3.1

- The right-click menu has one entry now, "Furl", with all commands in its submenu. Up to now there were as many as five on an archive.

## 1.3.0

- Archives of more than 256 MB get smaller, often by a lot: whatever repeats anywhere in them is stored only once now, however far apart it is. Before,
  Furl only found it nearby. Build folders, backups and several versions of a project gain most. One folder of 7.3 GB got 24 % smaller
  at every level; with Maximum it is 11 % smaller now than with 7-Zip at its strongest setting. Packing it takes less time than before.
- Such archives can only be opened by Furl 1.3 and later; earlier versions say that they were made by a newer one. All others can still be opened by
  every version.
- Sounds in stereo inside of tar files get smaller with Maximum.

## 1.2.0

- Furl is installed for everybody who uses the PC now, in Program Files. That is why Windows asks for administrator rights when it is installed
  or updated. The copy that you have, which was for you alone, moves over by itself, and your settings stay.
- Jobs from the right-click menu have a small window of their own. When all went well it closes after a second; Settings can change that, under
  Explorer.
- New in the right-click menu: "Furl here" packs files and folders at once and asks nothing.
- `.furl` files open with Furl from now on. The installer can also offer Furl for ZIP, 7z, RAR and other archives.
- Cancelling and closing work at once, whatever kind of archive Furl is busy with.
- Old ZIP archives: the app shows names with letters like ä or é correctly now, as the command line did before, and it takes passwords with
  such letters that other programs have set.
- Damaged ZIP archives: every file that cannot be extracted is reported now.
- Furl no longer changes TAR archives with several global headers in a way that makes them unreadable.
- Furl is written in Rust now, no longer in C++. It makes the same archives as before, just as fast.

## 1.1.1

- The installer adds Furl to the right-click menu of files, folders and archives, unless you untick that. An update leaves the menu as it is:
  the switch for it is in Settings, under Explorer.
- An update no longer takes `furl` out of the command line (PATH). If that has happened to you, start the installer once more and tick the box
  for it.

## 1.1.0

- The standard level (Balanced, `-2`) packs large files about twice as quickly and unpacks them a little sooner. For that their archives get
  larger: by 8 % for mixed data and up to 16 % for programs. Most are still smaller than those of 7-Zip at its strongest setting. Who wants
  them as small as before takes Maximum.
- Folders full of small files, such as source code, are packed more thoroughly: they take up to a third longer than before and get up to 3 %
  smaller, most of them smaller than with 7-Zip.
- Maximum (`-3`) takes a fifth to a half less time, for archives of the same size, and a third less memory for large ones.
- Large archives: less time is lost between their parts.
- Archives made by this version can be opened with 1.0 as well, and the other way round.
- `furl --version` and `furl --help` do what everybody expects.

## 1.0.0

- The first release: the `.furl` format, an app and a command line tool for Windows.
- Opens ZIP, 7z, RAR, TAR, ISO, CAB and many other archives; creates and changes ZIP, 7z and TAR.
- Looks for updates and installs them when you want it.
