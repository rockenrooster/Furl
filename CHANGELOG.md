# Changes

What is new in each version, for people who use Furl. The app shows these lines when it offers an update.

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
