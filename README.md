# Furl

An archiver for Windows: a file format (`.furl`), an engine in Rust, a command line tool and an app. The command line tool runs on Linux as well.
ZIP, 7z, TAR, RAR and many other archives can be opened, too, and the first three made.

**[Download Furl](https://github.com/rockenrooster/Furl/releases/latest)**: `Furl-Setup.exe` installs it for everybody who uses the
PC, which takes administrator rights, and it can update itself afterwards. The ZIP file has the same programs for use without installing. For Linux there is
`furl-<version>-linux-x64.tar.gz`: unpack it and start `./furl`.

![An archive in Furl](docs/images/archive.png)

## How it compares

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/benchmarks-dark.svg">
  <img alt="Bars for size, time to pack and time to unpack. Source code, 101 MB: Furl Balanced 17.7 MB in 0.8 s, zstd 26.5 MB in 0.7 s, 7-Zip Ultra 20.0 MB in 37 s. One large file, 212 MB: 48.5 MB in 0.27 s, 66.2 MB in 0.35 s, 48.7 MB in 77 s. Packages, 260 MB: 137 MB in 3.8 s, 237 MB in 0.6 s, 228 MB in 41 s. A large folder, 7.3 GB: 1,223 MB in 6.8 s, 2,084 MB in 15 s, 897 MB in 210 s, and Furl Maximum 783 MB in 27 s." src="docs/images/benchmarks-light.svg" width="880">
</picture>

Furl 1.4.0, 7-Zip 26.06 and zstd 1.5.7 at their defaults, 7-Zip also at `-mx9`, on the 16 cores of a Ryzen 9 5950X. zstd needs tar for folders. Best of several runs, and everything
unpacked was compared with the original. [docs/BENCHMARKS.md](docs/BENCHMARKS.md) has all numbers as tables, the conditions, and the cases where Furl does not win.

- **Balanced** (`-2`, default) is for almost everything: smaller than 7-Zip at its strongest setting (except for large folders of programs and libraries, like the last one), and at least ten times
  as quick. It takes about as long as zstd or less; only packed files take longer, because it opens them.
- **Maximum** (`-3`) is for archives that are kept or sent: 12 to 52 % smaller than 7-Zip at its strongest setting here, and 6 to 60 times as quick.
- **Fast** (`-1`) is for when time counts: smaller than zstd, and more than twice as quick in both directions. It leaves packed files as they are.

## The app

| | | |
|---|---|---|
| ![Home](docs/images/home.png) | ![A new archive](docs/images/create.png) | ![Unfurling](docs/images/unfurling.png) |

`FurlApp.exe` opens, creates, updates, tests and extracts archives of all kinds. Drop files on it to furl them, or an archive
to unfurl it. Each archive is drawn as a roll whose stripes show what is inside. Light, dark and high contrast themes, keyboard
and screen reader support.

**Right-click menu.** One entry, "Furl", opens to all commands. "Furl here" packs files and folders at once, and "Furl into an archive..." asks for
name and kind first. Archives of all kinds also have "Unfurl here" and "Unfurl to...". A job from there has a small window, which closes by itself a second after all
went well. Windows 11 shows the entry under "Show more options".

**Versions of a folder.** An archive can keep every state of a folder that you give it, like a backup does. Only what has changed since the last time is read and stored, so another version of
a folder with 4,500 files takes less than a second, and as much room as the changes. Any version can be looked at, tested and extracted, and forgotten again, which frees its space. If the PC goes
off in the middle of it, all earlier versions are still there.

<img alt="The versions that an archive keeps, with what each of them has added" src="docs/images/versions.png" width="640">

**Self-extracting archives.** Choose `.furl.exe` for a new one: it unpacks itself on any PC with Windows 10 or 11, for people who do not have Furl. They
choose where it goes in a small window, and you can suggest a file that is opened afterwards, a `setup.exe` for example. Windows usually hides `.exe`, so
they see "photos.furl" with Furl's icon. Furl opens and changes them like any other archive, and opens those of 7-Zip and WinRAR.

<img alt="A self-extracting archive asks where its files go" src="docs/images/self-extracting.png" width="460">

**Installing.** Furl goes into Program Files. The installer has a tick for the right-click menu, for opening `.furl` files with Furl, for offering
Furl under "Open with" for ZIP, 7z, RAR and other archives, and for the `furl` command in the command line (PATH). Untick what you do not want;
the first three are switches in Settings as well. Versions 1.0 and 1.1 were installed for one user, in AppData: such a copy moves over by
itself, and your settings stay in your profile.

**Updates.** At most once a day, when it starts, Furl asks GitHub for the number of the newest version. It sends nothing but its own, and Settings
can switch that off. If there is a newer one a small button appears. Nothing is downloaded before you press it, and nothing
is installed whose signature, size and checksum are not right. Then Windows asks for permission.

## The command line

```
furl a photos.furl D:\Photos          create an archive, or add to it
furl a photos.furl.exe D:\Photos      the same as a program that unpacks itself
furl x photos.furl -o D:\Restored     extract
furl l photos.furl                    list
furl t photos.furl                    test every checksum
furl d photos.furl "old/*"            delete from the archive
furl i photos.furl                    details

furl s work.furl D:\Work              keep another version of a folder: only what has changed is read and stored
furl v work.furl                      list the versions; -v 3 picks one for l, x, t and i
furl f work.furl 1-9                  forget versions and free their space
furl m backup.furl D:                 experimental: keep an image of a whole drive, as administrator; it is extracted as a virtual disk (.vhdx)
```

`-1`, `-2` (default) and `-3` choose between fast, balanced and maximum, `-p` sets a password, `furl` alone lists the rest.
A self-extracting archive can be told what to do as well: `photos.furl.exe -s -o D:\Restored` works without a window, `-y` without questions, `-?` lists all.
The exit code is 0 if all went well, 1 if something failed or files had to be left out, 2 if the command makes no sense, and 130 after Ctrl+C.

## Other formats

The name of a new archive decides on its format; the app has a list to choose from.

| | open, extract, test | create, add, delete | passwords |
|---|---|---|---|
| Furl, also self-extracting (`.furl.exe`) | yes | yes | yes, the names are encrypted as well |
| self-extracting archives of 7-Zip and WinRAR | yes | | open |
| ZIP | yes | yes | yes (AES-256; older ones can be opened) |
| 7z | yes | yes | yes, the names are encrypted as well |
| TAR, TAR.GZ, TAR.BZ2, TAR.XZ, TAR.ZST | yes | yes | |
| RAR, ISO, CAB, LZH, WIM, XAR, CPIO, RPM, AR and DEB, ARJ, DMG, VHD, MSI, CHM, UDF, SquashFS, WARC | yes | | open |
| single files packed with gzip, bzip2, xz, zstd, lz4, lzip, lzma, compress | yes | | |

All of them are packed with all cores, which makes TAR.GZ, TAR.BZ2 and large ZIP files several times faster than with the usual
tools. ZIP and GZIP are read by Furl itself. For the rest it uses the library behind the `tar` command that is a part of Windows, and
[7-Zip's](https://www.7-zip.org) `7z.dll`, which comes with Furl. Without that file next to the program most archives still
open, but not encrypted 7z and RAR, archives in several RAR parts, and the rarer kinds. Self-extracting archives need `Furl.sfx`, which has to lie
there as well.

RAR archives can only be made by WinRAR; its licence does not allow anyone else to do that. TAR, ISO, CPIO and AR archives have no
checksums for the contents of files, so nobody can tell if those are damaged. Furl says so when it tests them.

## What it does differently

- **It opens what is packed already.** ZIP files, app packages, documents, PNG pictures, GZIP, and programs with such data in them hardly shrink with other archivers.
  Furl takes the packed data apart, compresses the contents in its own way, and makes the very same bytes of them again when you unpack. If the contents lie beside such a file
  as well, it takes next to nothing. Maximum does the same with photographs (JPEG), which get a fifth smaller. Compressed sound, video, RAR and 7z stay as they are.
- **Many kinds of data, many methods.** Text goes through a dictionary of its words and a block sort. Programs have the
  operands of their instructions taken out into streams of their own. Tables are sorted backwards. Pictures and sound without
  compression are predicted from their neighbours. The rest gets a dictionary coder of its own. Samples decide, not file names.
- **Everything runs side by side.** Groups of 256 MB are read, searched for repeats and compressed by all cores at once, and
  written while the rest is still being compressed. Archives come out the same whatever the number of threads.
- **What repeats is stored once**, however far apart it is in the archive: whole files, other versions of them, or parts of a few hundred bytes.
- **Safe with hostile archives.** Every number from an archive is checked, every block has a checksum, names that Windows would
  misinterpret are refused or changed, nothing is ever written outside of the chosen folder, and the reader is fuzzed with
  archives whose checksums are valid.
- **Encryption** with AES-256-GCM, including the names; the key comes from PBKDF2-SHA-512.

## Requirements

Windows 10 or 11 on an x86-64 processor with AVX2 and BMI2 (Intel since 2013, AMD since 2015).

**Linux.** The command line tool runs on the same processors with glibc 2.17 or newer, which nearly every distribution has had since 2014, but not Alpine. `.furl` and `.zip` need nothing else; other kinds
use `libarchive.so.13` and `7z.so` if the system has them. Archives are the same as on Windows. The rights of files, symbolic links and names that Windows does not take are kept; owners, access lists and
extended attributes are not, and hard links become files of their own. There is no app for Linux.

Memory for several gigabytes, with 32 threads: up to 1.9 GB to compress at `-1`, 2.8 GB at `-2` and 4.3 GB at `-3`, and up to 2.2 GB to extract. With
four threads (`-t 4`) compressing takes 1.3, 1.9 and 2.8 GB. Smaller inputs need less. If files far apart have much in common, extracting takes up to a
quarter of the free memory in addition, 4 GB at most; with less it only takes longer.

## Limits

- New archives need Furl 1.5 or later; older versions say so. Furl opens all archives that older versions have made.
- One archive is one file; Furl opens archives in several parts but does not make them.
- What makes an archive self-extracting takes 1.6 MB. It needs the same processor as Furl does. Windows warns about programs from the internet that nobody
  has signed; whoever has a certificate can sign them like any other program.
- Links in archives of other kinds are not extracted; the list of files that were left out says so. Changing a TAR or ZIP archive
  keeps them, and everything else that Windows does not know, like owners and modes, as it was. 7z archives with links in them
  can only be read.
- Links to folders are stored as empty folders and not followed. Other names of the same file (hard links) become files of
  their own, which take next to no space in the archive.
- A damaged archive loses the blocks that are damaged and what depends on them. There is no recovery record.

## Building

Needs [Rust](https://rustup.rs) (rustup takes the version from `rust-toolchain.toml`), the C++ build tools of Visual Studio with a Windows SDK (for
the linker, the C runtime and the resource compiler) and PowerShell 7. The installer also needs [Inno Setup 6](https://jrsoftware.org/isinfo.php).

```
.\build.ps1 -ProgramsOnly       target\release\FurlApp.exe, furl.exe and Furl.sfx
.\build.ps1                     also what people get, in dist\: a folder, the same as a ZIP file, and the installer
cargo test --profile quick      the tests, a few minutes
```

`CLAUDE.md` explains how the source is organised, `docs/FORMAT.md` the format, `docs/DESIGN.md` the app and `docs/RESEARCH.md` what
was tried. `release.ps1` makes a release. Up to version 1.1.1 Furl was written in C++; that is in the history.

## Licence

Furl is under the [MIT License](LICENSE). `THIRD-PARTY-NOTICES.md` lists what others have contributed to the programs, with their licences.

It comes with `7z.dll` from 7-Zip by Igor Pavlov (https://www.7-zip.org, where its source code is, too). 7-Zip is licensed under the
GNU LGPL, some parts under BSD licenses, and its code for RAR may not be used to make a program that creates RAR archives. See
`third_party/7-Zip/License.txt`, which has to go along with the library.
