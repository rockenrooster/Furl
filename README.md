# Furl

**Small archives in seconds.** Furl packs files about as small as 7-Zip Ultra, or smaller, while being much faster. An app for Windows, an entry in the right-click menu and a command line tool, for Linux a command line tool.
It opens ZIP, 7z, RAR, TAR and many other archives as well. With it comes **Furl Backup**, an app that backs up your PC on a schedule.

In the Windows app, **Furl** packs your files into an archive and **Unfurl** extracts them to a folder. You can also use both commands from the right-click menu in File Explorer.

**[Download Furl](https://github.com/rockenrooster/Furl/releases/latest)**

- **Windows** — Run `Furl-Setup.exe` to install Furl, and tick **Install Furl Backup** if you want that too. Or download the portable ZIP, which only has Furl, and run `FurlApp.exe` from the extracted folder.
- **Linux** — Download the command-line tool for x86-64 or ARM64.

![A .furl archive open in the Windows app](docs/images/archive.png)

## How does Furl compare with 7-Zip and zstd?

<!-- evidence: graph-overview -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.svg">
  <img alt="Archive size and time per 1 GB. Furl Fast: size 257 MB, time to pack 1.42 s, time to unpack 1.35 s; Furl Balanced: size 218 MB, time to pack 3.19 s, time to unpack 2.39 s; Furl Maximum: size 197 MB, time to pack 8.66 s, time to unpack 3.33 s; Furl Ultra: size 171 MB, time to pack 19.3 s, time to unpack 9.55 s; zstd: size 326 MB, time to pack 2.10 s, time to unpack 2.85 s; 7-Zip: size 244 MB, time to pack 89.6 s, time to unpack 10.1 s; 7-Zip Ultra: size 235 MB, time to pack 128 s, time to unpack 10.8 s" src="docs/images/overview-light.svg">
</picture>
<!-- end -->

<!-- evidence: levels -->
In our tests across 14 public datasets, **Balanced**, the default setting, produced archives 7% smaller than 7-Zip Ultra on average. Furl compressed the files 40x as fast and extracted them 5x as fast.

- **Fast** compressed and extracted files faster than zstd and produced archives 21% smaller than zstd.
- **Maximum** produced archives 16% smaller than 7-Zip Ultra and compressed files 15x as fast.
- **Ultra** produced the smallest archives, 27% smaller than 7-Zip Ultra. Compression and extraction both took longer than with Maximum. Ultra is experimental and off by default.
<!-- end -->

The results depend on the files and the CPU. We ran these tests on a 12-core PC.

<!-- evidence: graph-kinds -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/kinds-dark.svg">
  <img alt="Smaller or larger than 7-Zip Ultra? Packages, packed files: Balanced −22%; Sound: Balanced −13%; Office files, PDF, mail: Balanced −13%; Databases, science, maps: Balanced −10%; Games and 3D: Balanced −9%; Windows and Linux programs: Balanced −8%; Photographs and pictures: Balanced −7%; Other text (JSON, XML, logs): Balanced −7%; Source code: Balanced −4%; Programs for ARM, Java, web: Balanced −2%; Fonts and translations: Balanced −1%; Video: Balanced +5%" src="docs/images/kinds-light.svg">
</picture>
<!-- end -->

[See the full results, test setup and instructions for running your own benchmarks.](docs/BENCHMARKS.md)

## What can I do with Furl?

- **Browse archives.** Open ZIP, 7z, RAR, TAR, ZPAQ and [other formats](docs/GUIDE.md#supported-formats), even [virtual disks](docs/GUIDE.md#open-disk-images). Search by name and extract just the files you need.
- **Back up your PC.** [Furl Backup](docs/FURL-BACKUP.md) saves your files or the whole PC to a drive, a shared folder or another of your PCs. That other PC keeps your old versions safe, even if ransomware gets onto yours. Make a USB stick while everything works, and you can restore your PC if it doesn't start any more.
- **Save versions of a folder.** Keep multiple backups in one `.furl` archive. Each new version stores only the changes. You can browse, compare or restore any saved version.
- **Compress files that are already compressed.** Furl can shrink some software packages, documents and images while preserving the original files byte for byte.
- **Protect files with a password.** Furl uses AES-256 encryption for the contents and file names in password-protected `.furl` archives.
- **Recover files.** If an archive is damaged, Furl tries to extract the readable files and lists any it couldn't recover.

| Furl files into an archive | Browse saved versions | Unfurl files to a folder |
|---|---|---|
| ![New archive settings](docs/images/create.png) | ![Version history](docs/images/versions.png) | ![Extraction progress](docs/images/unfurling.png) |

[Read the user guide](docs/GUIDE.md)

## Before you choose a format

**Only Furl opens `.furl` archives.** To share files with someone who doesn't have Furl, create a ZIP or a [self-extracting archive for Windows](docs/GUIDE.md#self-extracting-archives).

Furl 1.0 came out in December 2026. Keep a separate copy of important files.

Furl uses more memory than zstd, typically a few hundred MB and sometimes several GB for large folders.

<!-- evidence: few-cores -->
Furl is made for PCs with many CPU cores. The fewer you have, the further zstd is ahead. With four threads, zstd compressed files 4.0x as fast as Balanced in our tests, though into larger archives.
<!-- end -->

## Command line

These examples use Windows paths. Run `furl` without arguments to see all commands and options.

| Task | Command |
|---|---|
| Create an archive or add files | `furl a photos.furl D:\Photos` |
| Extract files | `furl x photos.furl -o D:\Restored` |
| List the contents | `furl l photos.furl` |
| Test the archive | `furl t photos.furl` |
| Save a new version of a folder | `furl s work.furl D:\Work` |

Use `-1` through `-4` to choose a compression level and `-p` to set a password.

## Requirements

- **Windows 11, or Windows 10 version 1809 or later,** on an x86-64 processor with SSE4.2 and POPCNT (Intel since 2009, AMD since 2011).
- **Linux** on the same processors, or on an ARM64 processor with CRC32 instructions. The Linux packages require glibc 2.17 or later.

On processors without AVX2, Furl is 10–20% slower. The archives are identical.

## Learn more

- [User guide](docs/GUIDE.md) · [Furl Backup](docs/FURL-BACKUP.md) · [How Furl works](docs/HOW-IT-WORKS.md) · [Benchmarks](docs/BENCHMARKS.md) · [Opening archives safely](docs/SAFETY.md)
- [Changelog](CHANGELOG.md) · [Roadmap](docs/ROADMAP.md)
- [Development guide](docs/DEVELOPMENT.md) · [File format](docs/FORMAT.md) · [Contributing](CONTRIBUTING.md)

Found a bug or a file that compresses poorly? [Open an issue](https://github.com/rockenrooster/Furl/issues) with your Furl version, the file type and what happened.

Furl is free and open source under the [MIT License](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.md) for other components and their licenses.
