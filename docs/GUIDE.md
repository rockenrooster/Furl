# Using Furl

- [The app](#the-app) · [Right-click menu](#right-click-menu) · [Levels](#levels) · [Versions of a folder](#versions-of-a-folder) · [Archives that unpack themselves](#archives-that-unpack-themselves)
- [Command line](#command-line) · [Other kinds of archives](#other-kinds-of-archives) · [Links](#links) · [Installing and updates](#installing-and-updates) · [Linux](#linux) · [Limits](#limits)

## The app

Drop files on it to pack them ("furl"), or an archive to unpack it ("unfurl"). An archive opens like a folder: look around, search, open a file with a double click, drag files out or in, delete them. The roll on top shows in stripes what is inside.

| | |
|---|---|
| ![Home](images/home.png) | ![A new archive](images/create.png) |

While it works, two meters show how much of the processor and of the memory it takes. **Pause** leaves the PC to you until you go on. **Background** goes on working, but everything else on the PC comes first. In the end you see what came of it.

In the settings: light, dark or like Windows, English or Chinese, a compact look, the usual level, where new archives go, how many threads it may use.

## Right-click menu

"Furl" has everything in one entry. **Furl here** packs at once, **Furl into an archive...** asks for name and kind first. For archives there are **Unfurl here** and **Unfurl to...** A small window shows how far it is, and closes by itself when all went well.

![The small window](images/small-window.png)

On Windows 11 it is in the menu that opens first. The newest updates put all apps under "App extensions" there: "Customize menu", the last line, brings Furl up. A copy that you have not installed is under "Show more options".

## Levels

| | |
|---|---|
| **Fast** `-1` | for large amounts of data, when time matters most |
| **Balanced** `-2` | the usual one |
| **Maximum** `-3` | for what you keep or send: smaller, still quick to unpack |
| **Ultra** `-4` | as small as it gets. Much slower, and whoever unpacks it has to do the same work again: that takes up to eight times as long as with Maximum. Off until you switch it on in the settings. It is new, so test an archive that matters once you have made it (`furl t`, or "Test archive") |

## Versions of a folder

One archive can keep every state of a folder, like a backup. Only what has changed is read and stored: another version of 4,500 files takes less than a second. Any version can be looked at, extracted and forgotten again. If the PC goes off in the middle, all earlier versions are still there.

<img alt="The versions that an archive keeps, with what each of them has added" src="images/versions.png" width="640">

```
furl s work.furl D:\Work              keep another version
furl s work.furl D:\Work --keep 5     and only the latest five
furl v work.furl                      list them
furl v work.furl 3                    which files number 3 has changed: new, changed, moved, gone
furl v work.furl 1 3                  and all that is different between 1 and 3
furl x work.furl -v 3 -o D:\Old       unpack number 3
furl f work.furl 1-9                  forget some
```

If a file cannot be read, or a whole drive is away, the new version has it as it was the last time, and Furl says so. `--keep` then deletes nothing until all is there again.

## Archives that unpack themselves

Choose `.furl.exe` for a new archive. It unpacks itself on any PC with Windows 10 or 11, asks where to, and can open a file afterwards, such as a `setup.exe`. Windows warns about such programs from the internet, as nobody has signed them.

<img alt="A self-extracting archive asks where its files go" src="images/self-extracting.png" width="460">

`photos.furl.exe -s -o D:\Restored` works without a window, `-?` lists what else it can do.

## Command line

```
furl a photos.furl D:\Photos          pack, or add to an archive
furl a photos.furl.exe D:\Photos      make an archive that unpacks itself
furl x photos.furl -o D:\Restored     unpack
furl l photos.furl                    list
furl t photos.furl                    test
furl d photos.furl "old/*"            delete from it
furl i photos.furl                    what kind of archive it is
furl m backup.furl D:                 experimental: an image of a whole drive, as administrator; it comes out as a virtual disk (.vhdx)
furl m system.furl C: --disk          the same with all of the disk that the drive lies on
```

| | |
|---|---|
| `-1` to `-4` | the level |
| `-p PASSWORD` | lock it, or open a locked one |
| `-x PATTERN` | leave something out |
| `-t N` | use only so many threads |
| `--background` | let everything else on the PC go first |
| `--links-outside skip` | leave out links that lead to something outside of the folder |

It ends with 0 if all went well, 1 if something failed or was left out, 2 if the command makes no sense, 130 after Ctrl+C. `furl` alone lists everything.

## Other kinds of archives

The name of a new archive decides what it becomes.

| | open and test | make and change | passwords |
|---|---|---|---|
| Furl (`.furl`, `.furl.exe`) | yes | yes | yes, names included |
| ZIP | yes | yes | yes |
| 7z | yes | yes | yes, names included |
| TAR, TAR.GZ, TAR.BZ2, TAR.XZ | yes | yes | |
| TAR.ZST | yes | on Windows 11 and Linux | |
| RAR, ISO, CAB, LZH, WIM, DEB, RPM, MSI, DMG, VHD and others | yes | | open |
| single files with gzip, bzip2, xz, zstd, lz4 | yes | | |

They are packed with all cores as well. RAR archives can only be made by WinRAR, as its licence says. TAR and ISO files have no checksums for their contents, so nobody can tell whether those are damaged; Furl says so when it tests them.

ZIP is read by Furl itself. For the others it takes the library of Windows and `7z.dll` of [7-Zip](https://www.7-zip.org), which has to lie beside the program. 7z archives from a 7-Zip with additional codecs open if they are packed with Zstandard.

## Links

A link in a folder can lead to something that you do not want to pass on. Before anything from outside of the folder gets into an archive, the app shows you these links and asks. On the command line Furl follows them and says so; `--links-outside skip` leaves them out.

![Furl asks whether to include what links lead to](images/links.png)

Links in archives of other kinds are not unpacked, and Furl names them.

## Installing and updates

Furl goes into Program Files. The installer asks about the right-click menu, opening `.furl` files, "Open with" for other archives, and the `furl` command; most of that can be changed in the settings later.

At most once a day Furl asks GitHub for the newest version, and sends nothing but its own number. Nothing is downloaded before you press the button, and nothing is installed whose signature is not right. A switch in the settings turns that off.

To go back to an older version, uninstall the newer one first. Archives made with 1.6 or later need 1.6.

## Linux

The command line tool runs on every distribution with glibc 2.17 or newer (nearly all since 2014, but not Alpine). `.furl` needs nothing else. Other kinds of archives take `libarchive.so.13` and `7z.so`, if the system has them. Rights of files and symbolic links are kept, owners and access lists are not.
There is a package for ARM64 as well, for servers and small computers with such a processor.

## Limits

- Archives made by Furl 1.6 or a later version need Furl 1.6 at least. It opens all that older versions have made.
- Furl opens archives in several parts, but does not make them.
- A damaged place in an archive costs all files that need it. All others come out, and Furl names those that are lost.
- **Memory:** a folder of 5.9 GB took, with 24 threads, 1.1 GB to pack at `-1`, 1.5 GB at `-2`, 2.0 GB at `-3` and 2.4 GB at `-4`, and up to 2.3 GB to unpack. Fewer threads take less: with four (`-t 4`) it was 1.3 GB at `-2`.
- Owners, access lists and other names of the same file (hard links) are not kept as such.
