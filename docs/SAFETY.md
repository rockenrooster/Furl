# Is it safe to open an archive from someone else?

This page explains what a malicious archive can try, how Furl protects you, and what Furl can't do for you. It also says what [Furl Backup](#furl-backup) may do on your PC. If you want to know whether your own files are safe with Furl, see [Is anything lost?](HOW-IT-WORKS.md#is-anything-lost)

## In short

- **Browsing an archive in Furl doesn't run the programs inside it.** When you unfurl an archive, its files go into the folder you choose.
- **A self-extracting archive is itself a Windows program.** If you only want to see what's inside, start Furl and choose **Open archive**.
- **Furl doesn't scan for malware.** An archive can contain a harmful program. Think before you open files that came out of one.
- **Furl is young.** The project tests how Furl handles damaged and malicious archives. Furl hasn't had an independent security audit.

## What a malicious archive can try

| It tries to | What Furl does |
|---|---|
| write outside your folder, with names like `..\..\Startup\x.exe` or `C:\x` | Furl doesn't open a `.furl` archive with such a name at all. In other formats, those parts of the name lose their meaning, and the file ends up inside the folder you chose. |
| use names that mean something to Windows, such as `CON`, `NUL` or `file.txt:hidden` | The files get ordinary names, such as `CON_`. On Windows 10, that goes for `con.txt` and `aux.c` as well. |
| lead out of the folder through a link (Linux) | Furl creates links last, when all files are in place, and never writes through a link that's already there. On Windows, Furl doesn't create any links. |
| replace one of your files | The app asks you first. In scripts, `furl x` skips existing files unless you add `-y`. An old file only goes when the new one is complete and its checksum is right. |
| use up all memory, with a few bytes that claim to be huge | Furl checks every number before using it, and blocks in a `.furl` archive have a maximum size. If memory runs out anyway, the job ends with an error. |
| keep Furl busy forever | There are limits for this, and **Cancel** works within a fraction of a second. |
| fill the disk | This can happen. The app and `furl l` show how much space the files need, but Furl doesn't set a limit. |
| look like something else in the list, with invisible characters or line breaks in names | Furl shows these characters. |
| make Furl read or write memory it shouldn't | See [Memory](#memory). |

- **Self-extracting archives can overwrite files.** Started with `-s` or `-y`, a self-extracting archive replaces existing files without asking. Choose an empty folder for this.
- **Links in your own folder still count.** If the folder you extract to on Windows already contains links to other places, files go through them. An archive can't create such links.
- **Downloads stay marked.** Windows marks files from the internet and warns you before it runs them. Files from a marked archive get the same mark.
- **What Furl's self-extracting archives do:** they ask where the files should go, load no libraries from the folder they are in, and can only *suggest* a file to open afterwards.
- **Passwords.** Nobody can read the contents of a password-protected `.furl` archive, or change them unnoticed, without the password. Without a password, anyone who can change the file can change what's in it. Checksums only find accidental damage. [More about passwords](HOW-IT-WORKS.md#passwords)

## Memory

Furl is written in Rust, which rules out many of the bugs that make archivers dangerous. Not all of them, though: for speed, the innermost loops use code where Rust doesn't check every access (`unsafe`). A clever archive would aim there, so most of the tests do too.

- **A fuzzer** creates archives that are wrong on purpose but have valid checksums, so that they get as far as possible. It changes every kind of number in an archive, damages files of other formats, refuses memory at any moment, lets disks fail and cancels jobs halfway. It runs for every change on GitHub, on Windows and Linux, and longer once a week and before a release.
- **Guard pages:** with `--guard`, every block of memory ends at a page that nothing may touch. One byte too far ends the program.
- **AddressSanitizer** watches every access while Furl compresses, extracts and opens damaged archives (`tools/sanitize.py`).
- These tools are tested too: they get bugs planted on purpose and have to find them.

**Code from others.** 7z, RAR and many rarer formats go through `7z.dll`, the 7-Zip library. Some others use the archive library of Windows or Linux. A bug there also affects Furl. The system library would start other programs for some formats, such as an `lz4.exe` in the current folder. Furl leaves those parts out, and a test checks that no such program is ever started. Furl uses the `7z.dll` that comes with it and updates it together with Furl. If only an installed 7-Zip is there, Furl uses that one, but doesn't open disk images with versions before 26.01, because these had a security hole there. Furl's own code reads `.furl`, ordinary ZIP files, GZIP, LZ4 and ZPAQ.

**Programs inside ZPAQ archives.** Every ZPAQ archive contains small programs that say how to unpack it. Furl never lets the CPU run them directly. It goes through them step by step, and they can only use the memory that Furl sets aside for them. They can't reach your files or anything else on your PC. If one of them never ends, you can still cancel.

## Updates

If you leave update checks on, Furl asks GitHub for a newer version each time you open it and sends nothing but its own version number. It only accepts an update whose signature fits the key built into Furl, and it only downloads and installs when you say so. Furl's programs aren't signed with a certificate that Windows knows, because that costs money every year. Windows may therefore say "unknown publisher".

## Furl Backup

You only have Furl Backup if you ticked it in the installer. It works differently from Furl:

- **It runs all the time, as a Windows service with full rights.** Otherwise, it couldn't back up files that only other people on this PC can open. Changing a backup takes administrator rights.
- **Backups aren't encrypted.** Only administrators and the person who set up a backup can open it, but someone who takes the disk can read everything. Encrypt the disk if that matters to you.
- **Nobody can connect to your PC** unless you turn on **Keep backups for other PCs**. Then other PCs on your network can reach a second service, which only has the rights to the folder with the backups. They need a code from you. [How that works](BACKUP-PROTOCOL.md)
- **It asks GitHub for a newer version once a day,** or every hour if another of your PCs already has one. It sends nothing but its own version number. It installs updates only when you say so, or if you've turned on **Install updates automatically**.

## What Furl doesn't do

- It doesn't run in a sandbox. Furl can do whatever you can do on this PC.
- It doesn't look for viruses. It writes files as they are, and your virus scanner sees them then.
- It doesn't hide that a password-protected archive exists: its size and the fact that Furl made it are visible.
- It can't always stop another program on your PC that interferes. If one swaps a folder for a link at just the wrong moment, files can end up somewhere else. See the [known limitations](ROADMAP.md#known-limitations).
- It can't notice if someone puts back an older copy of an archive, even one with a password. If the archive keeps versions, check the date of the newest one.

## Found something?

[SECURITY.md](../SECURITY.md) explains how to tell us without telling everyone else. To try it yourself, run `cargo fuzz --only attacks`. [DEVELOPMENT.md](DEVELOPMENT.md#testing) has the rest.
